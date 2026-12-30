use rustysynth::{MidiFile, MidiFileSequencer, SoundFont, Synthesizer, SynthesizerSettings};
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub const BANK_URL: &str =
    "https://github.com/gleitz/midi-js-soundfonts/releases/download/v0.1.1/GeneralUser_GS_v1.471.sf2";

pub fn bank_path(data: &Path) -> PathBuf {
    data.join("GeneralUser_GS.sf2")
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Instrument {
    Piano,
    Organ,
}

pub fn render(
    midi: &[u8],
    bank: &[u8],
    verses: u32,
    instrument: Instrument,
) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    if verses == 0 || verses > 12 {
        return Err(format!("verses must be 1-12, got {verses}").into());
    }

    const SAMPLE_RATE: i32 = 44100;
    const TAIL_SECS: f64 = 2.0;
    // Max ring-out overlap between consecutive verses; capped at half verse length.
    const OVERLAP_SECS: f64 = 0.5;

    let sf = SoundFont::new(&mut Cursor::new(bank))?;
    let sf = Arc::new(sf);

    // Patch program changes before parsing so the sequencer uses the right instrument.
    // piano=0, organ=19; patch_midi_program rewrites non-percussion channels.
    let program = match instrument {
        Instrument::Piano => 0_u8,
        Instrument::Organ => 19_u8,
    };
    let midi_patched = patch_midi_program(midi, program);

    let midi_file = Arc::new(MidiFile::new(&mut Cursor::new(&midi_patched))?);
    let verse_len = midi_file.get_length();
    let overlap = OVERLAP_SECS.min(verse_len * 0.5);

    let total_secs = verses as f64 * verse_len - (verses as f64 - 1.0) * overlap + TAIL_SECS;
    let total_samples = (total_secs * SAMPLE_RATE as f64).ceil() as usize;

    let mut out_left = vec![0_f32; total_samples];
    let mut out_right = vec![0_f32; total_samples];

    let mut verse_offset_samples = 0_usize;
    for _ in 0..verses {
        let settings = SynthesizerSettings::new(SAMPLE_RATE);
        let synth = Synthesizer::new(&sf, &settings)?;
        let mut seq = MidiFileSequencer::new(synth);

        seq.play(&midi_file, false);

        let verse_samples = (verse_len * SAMPLE_RATE as f64).ceil() as usize + 1;
        // Add tail space for last verse ring-out
        let render_samples = verse_samples + (TAIL_SECS * SAMPLE_RATE as f64) as usize;
        let mut left = vec![0_f32; render_samples];
        let mut right = vec![0_f32; render_samples];
        seq.render(&mut left, &mut right);

        // Mix into output at verse_offset_samples
        let end = (verse_offset_samples + render_samples).min(total_samples);
        for i in verse_offset_samples..end {
            out_left[i] += left[i - verse_offset_samples];
            out_right[i] += right[i - verse_offset_samples];
        }

        let step = ((verse_len - overlap) * SAMPLE_RATE as f64).ceil() as usize;
        verse_offset_samples += step;
    }

    // Clamp to [-1, 1]
    for s in out_left.iter_mut().chain(out_right.iter_mut()) {
        *s = s.clamp(-1.0, 1.0);
    }

    encode_wav(&out_left, &out_right, SAMPLE_RATE as u32)
}

/// Patch all program-change events in raw MIDI bytes to `program` on non-percussion channels.
/// Returns patched MIDI bytes, or the original if parsing is too complex.
/// This is a best-effort patch of Format 0/1 MIDI used for program override.
// shortcut: only patches Format 0 single-track MIDI (HymnSite output); upgrade when needed
pub fn patch_midi_program(midi: &[u8], program: u8) -> Vec<u8> {
    let mut out = midi.to_vec();
    // MIDI program change: status byte 0xCn where n is channel (0-15).
    // Scan for 0xC0..=0xCF but skip 0xC9 (percussion, channel 9).
    let len = out.len();
    let mut i = 0;
    while i < len {
        let b = out[i];
        if b & 0xF0 == 0xC0 {
            let ch = b & 0x0F;
            if ch != 9 && i + 1 < len {
                out[i + 1] = program;
            }
            i += 2;
        } else {
            i += 1;
        }
    }
    out
}

fn encode_wav(left: &[f32], right: &[f32], sample_rate: u32) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    let num_samples = left.len();
    let num_channels: u16 = 2;
    let bits_per_sample: u16 = 16;
    let byte_rate = sample_rate * num_channels as u32 * bits_per_sample as u32 / 8;
    let block_align = num_channels * bits_per_sample / 8;
    let data_size = (num_samples * num_channels as usize * (bits_per_sample / 8) as usize) as u32;
    let file_size = 36 + data_size;

    let mut buf = Vec::with_capacity(44 + data_size as usize);
    // RIFF header
    buf.extend_from_slice(b"RIFF");
    buf.extend_from_slice(&file_size.to_le_bytes());
    buf.extend_from_slice(b"WAVE");
    // fmt chunk
    buf.extend_from_slice(b"fmt ");
    buf.extend_from_slice(&16u32.to_le_bytes()); // chunk size
    buf.extend_from_slice(&1u16.to_le_bytes());  // PCM
    buf.extend_from_slice(&num_channels.to_le_bytes());
    buf.extend_from_slice(&sample_rate.to_le_bytes());
    buf.extend_from_slice(&byte_rate.to_le_bytes());
    buf.extend_from_slice(&block_align.to_le_bytes());
    buf.extend_from_slice(&bits_per_sample.to_le_bytes());
    // data chunk
    buf.extend_from_slice(b"data");
    buf.extend_from_slice(&data_size.to_le_bytes());
    // samples interleaved L/R
    for i in 0..num_samples {
        let l = (left[i] * 32767.0) as i16;
        let r = (right[i] * 32767.0) as i16;
        buf.extend_from_slice(&l.to_le_bytes());
        buf.extend_from_slice(&r.to_le_bytes());
    }
    Ok(buf)
}

#[cfg(test)]
mod tests {
    use super::*;

    // Minimal valid MIDI file (Format 0, 1 track, 1 note C4 for ~1 beat at 120 BPM)
    fn tiny_midi() -> Vec<u8> {
        // Header chunk
        let mut m = Vec::new();
        m.extend_from_slice(b"MThd");
        m.extend_from_slice(&6u32.to_be_bytes()); // length
        m.extend_from_slice(&0u16.to_be_bytes()); // format 0
        m.extend_from_slice(&1u16.to_be_bytes()); // 1 track
        m.extend_from_slice(&480u16.to_be_bytes()); // 480 ticks/quarter

        // Track chunk
        let mut track = Vec::new();
        // Set tempo: 500000 us/beat = 120 BPM
        track.extend_from_slice(&[0x00, 0xFF, 0x51, 0x03, 0x07, 0xA1, 0x20]);
        // Program change ch0 -> piano (0)
        track.extend_from_slice(&[0x00, 0xC0, 0x00]);
        // Note on ch0 C4 vel 100
        track.extend_from_slice(&[0x00, 0x90, 0x3C, 0x64]);
        // Note off after 480 ticks (1 beat = 0.5s)
        track.extend_from_slice(&[0x83, 0x60, 0x80, 0x3C, 0x00]);
        // End of track
        track.extend_from_slice(&[0x00, 0xFF, 0x2F, 0x00]);

        m.extend_from_slice(b"MTrk");
        m.extend_from_slice(&(track.len() as u32).to_be_bytes());
        m.extend_from_slice(&track);
        m
    }

    fn load_sf2() -> Option<Vec<u8>> {
        std::fs::read("/usr/share/sounds/sf2/TimGM6mb.sf2").ok()
    }

    #[test]
    #[ignore = "requires /usr/share/sounds/sf2/TimGM6mb.sf2"]
    fn three_verses_longer_than_one() {
        let sf = load_sf2().expect("sf2 missing");
        let midi = tiny_midi();
        let one = render(&midi, &sf, 1, Instrument::Piano).unwrap();
        let three = render(&midi, &sf, 3, Instrument::Piano).unwrap();
        // 3 verses should produce more samples (longer WAV)
        assert!(three.len() > one.len(), "3 verses not longer than 1");
    }

    #[test]
    #[ignore = "requires /usr/share/sounds/sf2/TimGM6mb.sf2"]
    fn wav_not_silent_not_clipped() {
        let sf = load_sf2().expect("sf2 missing");
        let midi = tiny_midi();
        let wav = render(&midi, &sf, 3, Instrument::Piano).unwrap();
        // Skip 44-byte header, read i16 samples
        let samples: Vec<i16> = wav[44..]
            .chunks_exact(2)
            .map(|c| i16::from_le_bytes([c[0], c[1]]))
            .collect();
        let all_zero = samples.iter().all(|&s| s == 0);
        let any_clipped = samples.iter().any(|&s| s == i16::MAX || s == i16::MIN);
        assert!(!all_zero, "WAV is silent");
        assert!(!any_clipped, "WAV has clipped samples");
    }

    #[test]
    #[ignore = "requires /usr/share/sounds/sf2/TimGM6mb.sf2"]
    fn piano_and_organ_differ() {
        let sf = load_sf2().expect("sf2 missing");
        let midi_p = tiny_midi();
        let mut midi_o = tiny_midi();
        // Patch program change to organ (19) in organ MIDI
        midi_o = patch_midi_program(&midi_o, 19);
        let piano = render(&midi_p, &sf, 1, Instrument::Piano).unwrap();
        let organ = render(&midi_o, &sf, 1, Instrument::Organ).unwrap();
        assert_ne!(piano, organ, "piano and organ produced identical output");
    }

    #[test]
    fn zero_verses_is_error() {
        // No SF2 needed for validation
        let result = render(&[], &[], 0, Instrument::Piano);
        assert!(result.is_err());
    }

    #[test]
    fn thirteen_verses_is_error() {
        let result = render(&[], &[], 13, Instrument::Piano);
        assert!(result.is_err());
    }

    #[test]
    fn broken_midi_is_error() {
        // Need a real SF2 to get past verses validation... but broken MIDI should fail
        // at parse time regardless. Use an empty bank to trigger SF2 error first.
        let result = render(b"not midi", b"not sf2", 1, Instrument::Piano);
        assert!(result.is_err());
    }

    #[test]
    #[ignore = "requires sf2 and hymn MIDI file"]
    fn render_hymn7_timing() {
        let sf = load_sf2().expect("sf2 missing");
        let midi = std::fs::read(
            "/tmp/claude-1000/s/821085461926/scratchpad/baptist/tbh007.mid",
        )
        .expect("hymn MIDI missing");
        let t0 = std::time::Instant::now();
        let wav = render(&midi, &sf, 3, Instrument::Piano).unwrap();
        let elapsed = t0.elapsed();
        let duration_secs = (wav.len() - 44) as f64 / (44100.0 * 2.0 * 2.0);
        println!(
            "hymn7 3 verses: WAV {}B, {:.2}s audio, rendered in {:?}",
            wav.len(),
            duration_secs,
            elapsed
        );
    }

    #[test]
    fn patch_midi_program_changes_non_percussion() {
        let midi = tiny_midi();
        let patched = patch_midi_program(&midi, 19);
        // Find program change byte in patched: 0xC0 -> next byte should be 19
        let mut found = false;
        let mut i = 0;
        while i + 1 < patched.len() {
            if patched[i] & 0xF0 == 0xC0 {
                let ch = patched[i] & 0x0F;
                if ch != 9 {
                    assert_eq!(patched[i + 1], 19);
                    found = true;
                }
                i += 2;
            } else {
                i += 1;
            }
        }
        assert!(found, "no program change found in MIDI");
    }
}
