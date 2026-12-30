use crate::Result;
use rustysynth::{MidiFile, MidiFileSequencer, SoundFont, Synthesizer, SynthesizerSettings};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::SystemTime;

/// GeneralUser GS from its author's repository, pinned to one commit (see assets/README.md).
pub const BANK_URL: &str = "https://raw.githubusercontent.com/mrbumpy409/GeneralUser-GS/684543d5e5efaef08d02be50dcda8d552478fa60/GeneralUser-GS.sf2";

pub fn bank_path(data: &Path) -> PathBuf {
    data.join("GeneralUser_GS.sf2")
}

/// The size of the file at [`BANK_URL`]; any other is not it.
pub const BANK_SIZE: usize = 32_319_396;

const CACHE: &str = "music";
/// A long hymn is about 300 MB, so this keeps at least three.
const CACHE_BYTES: u64 = 1 << 30;

pub fn has_bank(data: &Path) -> bool {
    std::fs::metadata(bank_path(data)).is_ok_and(|m| m.len() == BANK_SIZE as u64)
}

/// Downloads the sound bank unless it is already there.
pub fn ensure_bank(data: &Path, fetch: &dyn Fn(&str) -> Result<Vec<u8>>) -> Result<()> {
    // an import and a Play must not both download it
    static DOWNLOAD: Mutex<()> = Mutex::new(());
    let _one = DOWNLOAD.lock().unwrap_or_else(PoisonError::into_inner);
    if has_bank(data) {
        return Ok(());
    }
    let missing = |why: String| {
        eprintln!("sound bank not downloaded: {why}");
        "The sound bank could not be downloaded, so there is no music yet. \
         Connect to the internet and press Play again."
    };
    let bytes = fetch(BANK_URL).map_err(|e| missing(e.to_string()))?;
    if bytes.len() != BANK_SIZE {
        return Err(missing(format!("{} bytes", bytes.len())).into());
    }
    write(&bank_path(data), &bytes)
}

/// Under another name and on the disk first, so a cut-off file is never taken for a whole one.
fn write(path: &Path, bytes: &[u8]) -> Result<()> {
    let part = path.with_extension("part");
    let written = std::fs::File::create(&part)
        .and_then(|mut file| {
            file.write_all(bytes)?;
            file.sync_all()
        })
        .and_then(|()| std::fs::rename(&part, path));
    if written.is_err() {
        // a full disk must not stay full
        let _ = std::fs::remove_file(&part);
    }
    Ok(written?)
}

/// The rendered file for this hymn, made now unless it is already in the cache.
pub fn cached(
    data: &Path,
    hymn: i64,
    midi: &[u8],
    verses: u32,
    instrument: Instrument,
    wanted: &dyn Fn() -> bool,
) -> Result<PathBuf> {
    // one rendering at a time: each takes hundreds of MB while it runs
    static RENDER: Mutex<()> = Mutex::new(());
    let _one = RENDER.lock().unwrap_or_else(PoisonError::into_inner);
    // the operator may have moved on while this waited behind another
    if !wanted() {
        return Err("that music is no longer wanted".into());
    }
    let mut hash = DefaultHasher::new();
    midi.hash(&mut hash);
    let folder = data.join(CACHE);
    // only a render writes here and this is the only one, so a part file is a crash's leftover
    for entry in std::fs::read_dir(&folder).into_iter().flatten().flatten() {
        if entry.path().extension().is_some_and(|e| e == "part") {
            let _ = std::fs::remove_file(entry.path());
        }
    }
    let name = format!("{hymn}-{verses}-{}-{:016x}.wav", instrument.name(), hash.finish());
    let file = folder.join(name);
    if !file.exists() {
        let bank = std::fs::read(bank_path(data))?;
        // the MIDI came from a web site: whatever it does, the program carries on
        let wav = std::panic::catch_unwind(|| render(midi, &bank, verses, instrument))
            .map_err(|_| "the music file of this hymn is damaged")??;
        std::fs::create_dir_all(&folder)?;
        write(&file, &wav)?;
        trim(&folder, &file, CACHE_BYTES);
    }
    Ok(file)
}

/// Removes the oldest files until the folder holds `limit` bytes, sparing `keep`.
fn trim(folder: &Path, keep: &Path, limit: u64) {
    let Ok(entries) = std::fs::read_dir(folder) else {
        return;
    };
    let mut files: Vec<(SystemTime, u64, PathBuf)> = entries
        .filter_map(|e| {
            let e = e.ok()?;
            let meta = e.metadata().ok()?;
            Some((meta.modified().ok()?, meta.len(), e.path()))
        })
        .collect();
    files.sort();
    let mut total: u64 = files.iter().map(|f| f.1).sum();
    for (_, size, path) in files {
        if total <= limit {
            break;
        }
        if path != keep && std::fs::remove_file(&path).is_ok() {
            total -= size;
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Instrument {
    Piano,
    Organ,
}

impl Instrument {
    fn name(self) -> &'static str {
        match self {
            Instrument::Piano => "piano",
            Instrument::Organ => "organ",
        }
    }
}

const SAMPLE_RATE: usize = 44100;
const TAIL_SAMPLES: usize = 2 * SAMPLE_RATE;
const MAX_VERSE_SECS: f64 = 600.0;
const MAX_TOTAL_SECS: f64 = 1800.0;

/// Renders one verse of `midi` and lays it down `verses` times, exactly one file length apart,
/// so the beat carries on and only the fading sound overlaps the next verse.
pub fn render(midi: &[u8], bank: &[u8], verses: u32, instrument: Instrument) -> Result<Vec<u8>> {
    if !(1..=12).contains(&verses) {
        return Err(format!("verses must be 1-12, got {verses}").into());
    }
    let program = match instrument {
        Instrument::Piano => 0,
        Instrument::Organ => 19,
    };
    let midi = force_program(midi, program)?;
    let midi = Arc::new(MidiFile::new(&mut midi.as_slice())?);
    let secs = midi.get_length();
    if !(secs > 0.0 && secs <= MAX_VERSE_SECS) {
        return Err(format!("MIDI length of {secs:.0} s is not a hymn verse").into());
    }
    if secs * f64::from(verses) > MAX_TOTAL_SECS {
        return Err("This hymn is too long: all the verses would run over 30 minutes.".into());
    }

    let bank = Arc::new(SoundFont::new(&mut &bank[..])?);
    let settings = SynthesizerSettings::new(SAMPLE_RATE as i32);
    let mut sequencer = MidiFileSequencer::new(Synthesizer::new(&bank, &settings)?);
    sequencer.play(&midi, false);

    let step = (secs * SAMPLE_RATE as f64).round() as usize;
    let mut left = vec![0_f32; step + TAIL_SAMPLES];
    let mut right = left.clone();
    sequencer.render(&mut left, &mut right);

    let left = repeat(&left, step, verses as usize);
    let right = repeat(&right, step, verses as usize);
    Ok(encode_wav(&left, &right))
}

fn repeat(verse: &[f32], step: usize, verses: usize) -> Vec<f32> {
    let mut out = vec![0_f32; (verses - 1) * step + verse.len()];
    for v in 0..verses {
        for (o, s) in out[v * step..].iter_mut().zip(verse) {
            *o += s;
        }
    }
    out
}

/// Makes every channel but the drums (9) play `program`: sets it at the start of the first
/// track, and rewrites the file's own program changes and bank selects. Events are walked
/// the way rustysynth reads them, so other bytes are never touched.
fn force_program(midi: &[u8], program: u8) -> Result<Vec<u8>> {
    let header = midi.get(..14).ok_or("MIDI file is cut off")?;
    // Signed, as rustysynth reads it: a negative count would load no tracks and panic.
    let tracks = i16::from_be_bytes([header[10], header[11]]);
    let division = i16::from_be_bytes([header[12], header[13]]);
    if &header[..4] != b"MThd" || tracks <= 0 || division <= 0 {
        return Err("not a usable MIDI file".into());
    }

    let mut out = midi.to_vec();
    let mut start = 14;
    for _ in 0..tracks {
        start = walk_track(&mut out, start, program)?;
    }

    let prefix: Vec<u8> = (0..16)
        .filter(|&channel| channel != 9)
        .flat_map(|channel| [0, 0xC0 | channel, program])
        .collect();
    let size = u32::from_be_bytes(out[18..22].try_into()?) + prefix.len() as u32;
    out[18..22].copy_from_slice(&size.to_be_bytes());
    out.splice(22..22, prefix);
    Ok(out)
}

/// Rewrites one track chunk starting at `start`; returns where the next one starts.
fn walk_track(midi: &mut [u8], start: usize, program: u8) -> Result<usize> {
    if midi.get(start..start + 4) != Some(b"MTrk") {
        return Err("MIDI track is missing".into());
    }
    let mut at = start + 4;
    let size = (0..4).try_fold(0, |n, _| Ok::<_, &str>(n << 8 | next(midi, &mut at)? as usize))?;
    let end = at + size;
    if end > midi.len() {
        return Err("MIDI track is cut off".into());
    }

    let mut status = 0;
    let mut ticks = 0_u64;
    loop {
        ticks += variable(midi, &mut at)? as u64;
        if ticks > i32::MAX as u64 {
            return Err("MIDI track is too long".into());
        }
        let new_status = *midi.get(at).ok_or("MIDI file is cut off")? >= 0x80;
        if new_status {
            status = next(midi, &mut at)?;
        }
        match status {
            // Under running status rustysynth reads these as two ignored data bytes.
            0xFF if new_status => {
                let kind = next(midi, &mut at)?;
                let length = variable(midi, &mut at)?;
                at += length;
                if kind == 0x2F {
                    return Ok(at.max(end));
                }
            }
            0xF0 | 0xF7 if new_status => {
                let length = variable(midi, &mut at)?;
                at += length;
            }
            _ => {
                let data = at;
                let first = next(midi, &mut at)?;
                let drums = status & 0x0F == 9;
                match status & 0xF0 {
                    0xC0 if !drums => midi[data] = program,
                    0xC0 | 0xD0 => {}
                    command => {
                        next(midi, &mut at)?;
                        // A bank select would pick a variation of the instrument.
                        if command == 0xB0 && first == 0 && !drums {
                            midi[data + 1] = 0;
                        }
                    }
                }
            }
        }
    }
}

fn next(midi: &[u8], at: &mut usize) -> std::result::Result<u8, &'static str> {
    let byte = *midi.get(*at).ok_or("MIDI file is cut off")?;
    *at += 1;
    Ok(byte)
}

/// A MIDI variable-length number (at most four bytes).
fn variable(midi: &[u8], at: &mut usize) -> std::result::Result<usize, &'static str> {
    let mut value = 0;
    for _ in 0..4 {
        let byte = next(midi, at)?;
        value = value << 7 | (byte & 0x7F) as usize;
        if byte < 0x80 {
            return Ok(value);
        }
    }
    Err("MIDI number is too long")
}

/// 16-bit stereo WAV, turned down as a whole if it would otherwise distort.
fn encode_wav(left: &[f32], right: &[f32]) -> Vec<u8> {
    let peak = left.iter().chain(right).fold(0.99_f32, |p, s| p.max(s.abs()));
    let gain = 0.99 / peak * 32767.0;
    let rate = SAMPLE_RATE as u32;
    let data = left.len() as u32 * 4;

    let mut wav = Vec::with_capacity(44 + data as usize);
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&(36 + data).to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes()); // PCM
    wav.extend_from_slice(&2u16.to_le_bytes()); // channels
    wav.extend_from_slice(&rate.to_le_bytes());
    wav.extend_from_slice(&(rate * 4).to_le_bytes());
    wav.extend_from_slice(&4u16.to_le_bytes()); // bytes per frame
    wav.extend_from_slice(&16u16.to_le_bytes()); // bits per sample
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&data.to_le_bytes());
    for (l, r) in left.iter().zip(right) {
        wav.extend_from_slice(&((l * gain) as i16).to_le_bytes());
        wav.extend_from_slice(&((r * gain) as i16).to_le_bytes());
    }
    wav
}

#[cfg(test)]
mod tests {
    use super::*;

    const SR: usize = 44100;

    fn smf(tracks: u16, division: u16, events: &[u8]) -> Vec<u8> {
        let mut m = b"MThd\0\0\0\x06\0\0".to_vec();
        m.extend_from_slice(&tracks.to_be_bytes());
        m.extend_from_slice(&division.to_be_bytes());
        if tracks > 0 {
            m.extend_from_slice(b"MTrk");
            m.extend_from_slice(&(events.len() as u32).to_be_bytes());
            m.extend_from_slice(events);
        }
        m
    }

    /// One C4 for half a second, no program change (like HymnSite files).
    fn tiny_midi() -> Vec<u8> {
        smf(1, 480, &[0, 0x90, 60, 100, 0x83, 0x60, 0x80, 60, 0, 0, 0xFF, 0x2F, 0])
    }

    fn bank() -> Vec<u8> {
        std::fs::read("/usr/share/sounds/sf2/TimGM6mb.sf2").expect("sf2 missing")
    }

    fn samples(wav: &[u8]) -> Vec<i16> {
        wav[44..].chunks_exact(2).map(|c| i16::from_le_bytes([c[0], c[1]])).collect()
    }

    #[test]
    #[ignore = "requires /usr/share/sounds/sf2/TimGM6mb.sf2"]
    fn organ_differs_without_program_changes() {
        let (sf, midi) = (bank(), tiny_midi());
        let piano = render(&midi, &sf, 1, Instrument::Piano).unwrap();
        let organ = render(&midi, &sf, 1, Instrument::Organ).unwrap();
        assert!(samples(&piano).iter().any(|&s| s != 0));
        assert_ne!(piano, organ);
    }

    #[test]
    #[ignore = "requires /usr/share/sounds/sf2/TimGM6mb.sf2"]
    fn own_and_mid_song_program_changes_are_overridden() {
        let own = smf(1, 480, &[
            0, 0xB0, 0, 8, 0, 0xC0, 40, 0, 0x90, 60, 100, 0x83, 0x60, 0x80, 60, 0,
            0, 0xC0, 56, 0, 0x90, 60, 100, 0x83, 0x60, 0x80, 60, 0, 0, 0xFF, 0x2F, 0,
        ]);
        let plain = smf(1, 480, &[
            0, 0x90, 60, 100, 0x83, 0x60, 0x80, 60, 0,
            0, 0x90, 60, 100, 0x83, 0x60, 0x80, 60, 0, 0, 0xFF, 0x2F, 0,
        ]);
        let sf = bank();
        for i in [Instrument::Piano, Instrument::Organ] {
            assert_eq!(render(&own, &sf, 1, i).unwrap(), render(&plain, &sf, 1, i).unwrap());
        }
    }

    #[test]
    #[ignore = "requires /usr/share/sounds/sf2/TimGM6mb.sf2"]
    fn running_status_and_c0_bytes_keep_the_notes() {
        // Delta 0xC0 0x00 is 8192 ticks; the text and tempo also hold 0xC0-range bytes.
        let tricky = smf(1, 9600, &[
            0, 0xFF, 0x01, 3, 0xC0, 0xC1, 0xC2,
            0, 0xFF, 0x51, 3, 0x07, 0xC0, 0x00,
            0, 0x90, 60, 100, 0xC0, 0x00, 60, 0,
            0, 64, 100, 0xC0, 0x00, 64, 0, 0, 0xFF, 0x2F, 0,
        ]);
        let plain = smf(1, 9600, &[
            0, 0xFF, 0x51, 3, 0x07, 0xC0, 0x00,
            0, 0x90, 60, 100, 0xC0, 0x00, 0x90, 60, 0,
            0, 0x90, 64, 100, 0xC0, 0x00, 0x90, 64, 0, 0, 0xFF, 0x2F, 0,
        ]);
        let sf = bank();
        let a = render(&tricky, &sf, 1, Instrument::Organ).unwrap();
        assert_eq!(a, render(&plain, &sf, 1, Instrument::Organ).unwrap());
    }

    #[test]
    #[ignore = "requires /usr/share/sounds/sf2/TimGM6mb.sf2"]
    fn verses_start_one_file_length_apart() {
        let (sf, midi) = (bank(), tiny_midi());
        let one = samples(&render(&midi, &sf, 1, Instrument::Organ).unwrap());
        let three = samples(&render(&midi, &sf, 3, Instrument::Organ).unwrap());
        let step = SR / 2 * 2; // 0.5 s of stereo samples
        assert_eq!(one.len(), step + 2 * SR * 2);
        assert_eq!(three.len(), 3 * step + 2 * SR * 2);
        for (i, &s) in three.iter().enumerate() {
            let want: i32 = (0..3)
                .filter_map(|v| i.checked_sub(v * step).and_then(|j| one.get(j)))
                .map(|&x| x as i32)
                .sum();
            assert!((s as i32 - want).abs() <= 3, "sample {i}: {s} != {want}");
        }
    }

    #[test]
    #[ignore = "requires /usr/share/sounds/sf2/TimGM6mb.sf2"]
    fn loud_music_is_scaled_not_cut_off() {
        let mut ev = Vec::new();
        for ch in (0..16u8).filter(|&c| c != 9) {
            ev.extend_from_slice(&[0, 0xB0 | ch, 7, 127]);
            for key in [36, 48, 55, 60, 64, 67, 72] {
                ev.extend_from_slice(&[0, 0x90 | ch, key, 127]);
            }
        }
        ev.extend_from_slice(&[0x87, 0x40, 0xFF, 0x2F, 0]);
        let out = samples(&render(&smf(1, 480, &ev), &bank(), 1, Instrument::Organ).unwrap());
        assert!(out.iter().any(|s| s.unsigned_abs() > 30000), "not loud enough to test");
        assert!(out.iter().all(|s| s.unsigned_abs() < 32767), "clipped");
    }

    #[test]
    fn bad_verse_counts_are_errors() {
        for v in [0, 13] {
            let e = render(&tiny_midi(), &[], v, Instrument::Piano).unwrap_err();
            assert!(e.to_string().contains("verses"));
        }
    }

    #[test]
    fn bad_midi_is_an_error_not_a_panic() {
        let good = tiny_midi();
        let mut cases: Vec<Vec<u8>> = (0..good.len()).map(|n| good[..n].to_vec()).collect();
        cases.push(b"not midi".to_vec());
        cases.push(smf(0, 480, &[])); // no tracks
        cases.push(smf(1, 0, &[0, 0xFF, 0x2F, 0])); // no time base
        cases.push(smf(1, 1, &[0xFF, 0xFF, 0xFF, 0x7F, 0xFF, 0x2F, 0])); // years long
        // A track count rustysynth reads as negative, with all those tracks present.
        let mut many = smf(0, 480, &[]);
        many[10..12].copy_from_slice(&0x8000u16.to_be_bytes());
        many.extend(b"MTrk\0\0\0\x04\0\xFF\x2F\0".repeat(0x8000));
        cases.push(many);
        for midi in cases {
            let e = render(&midi, &[], 1, Instrument::Piano).unwrap_err();
            assert!(e.to_string().contains("MIDI"), "{e}: {midi:?}");
        }
    }

    #[test]
    fn running_status_after_meta_and_sysex_takes_two_data_bytes() {
        // rustysynth ignores both `60 100` pairs; the walker has to stay in step with it.
        let events = [
            0, 0xFF, 0x01, 0, 0, 60, 100, 0, 0xF0, 1, 0xF7, 0, 60, 100,
            0, 0xC0, 40, 0, 0x90, 60, 100, 0x83, 0x60, 0x80, 60, 0, 0, 0xFF, 0x2F, 0,
        ];
        let out = force_program(&smf(1, 480, &events), 19).unwrap();
        let mut want = events;
        want[16] = 19;
        assert!(out.ends_with(&want), "{out:?}");
    }

    #[test]
    fn over_half_an_hour_of_verses_is_an_error() {
        // 400 ticks at one tick per half second: a 200 s verse.
        let midi = smf(1, 1, &[0x83, 0x10, 0xFF, 0x2F, 0]);
        let error = |v| render(&midi, &[], v, Instrument::Piano).unwrap_err().to_string();
        assert!(error(10).contains("30 minutes"), "{}", error(10));
        assert!(!error(9).contains("30 minutes"), "{}", error(9)); // fails on the empty bank
    }

    #[test]
    fn a_bank_of_any_other_size_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let error = ensure_bank(dir.path(), &|url| {
            assert_eq!(url, BANK_URL);
            Ok(vec![0; 100])
        })
        .unwrap_err();
        assert!(error.to_string().contains("sound bank"), "{error}");
        assert!(!bank_path(dir.path()).exists() && !has_bank(dir.path()));
        // one of the right size is kept and not fetched again
        ensure_bank(dir.path(), &|_| Ok(vec![0; BANK_SIZE])).unwrap();
        ensure_bank(dir.path(), &|_| panic!("fetched twice")).unwrap();
        assert!(has_bank(dir.path()));
    }

    #[test]
    fn a_failed_write_leaves_no_part_file() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("a.wav");
        std::fs::create_dir(&target).unwrap(); // the rename cannot replace a folder
        assert!(write(&target, b"music").is_err());
        assert!(!dir.path().join("a.part").exists());
    }

    #[test]
    fn part_files_left_by_a_crash_are_removed() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join(CACHE);
        std::fs::create_dir(&folder).unwrap();
        std::fs::write(folder.join("old.part"), b"half").unwrap();
        // there is no sound bank, so nothing is rendered
        assert!(cached(dir.path(), 1, &tiny_midi(), 1, Instrument::Piano, &|| true).is_err());
        assert!(!folder.join("old.part").exists());
    }

    #[test]
    fn a_render_nobody_wants_any_more_is_skipped() {
        let dir = tempfile::tempdir().unwrap();
        // without a sound bank a render would fail on reading it instead
        let error = cached(dir.path(), 1, &tiny_midi(), 1, Instrument::Piano, &|| false);
        let error = error.unwrap_err().to_string();
        assert!(error.contains("no longer wanted"), "{error}");
    }

    #[test]
    fn the_cache_drops_the_oldest_files() {
        let dir = tempfile::tempdir().unwrap();
        for (i, name) in ["a.wav", "b.wav", "c.wav"].iter().enumerate() {
            let file = std::fs::File::create(dir.path().join(name)).unwrap();
            file.set_len(100).unwrap();
            let age = std::time::Duration::from_secs(100 - i as u64);
            file.set_modified(std::time::SystemTime::now() - age).unwrap();
        }
        trim(dir.path(), &dir.path().join("a.wav"), 200);
        let left = |n: &str| dir.path().join(n).exists();
        // the one just made stays, though it looks oldest
        assert!(left("a.wav") && !left("b.wav") && left("c.wav"));
    }
}
