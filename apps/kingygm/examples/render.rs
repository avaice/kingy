use std::error::Error;
use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::path::PathBuf;

use kingygm::{AUDIO_RATE, Bank, Playback, Song};

fn main() -> Result<(), Box<dyn Error>> {
    let arguments: Vec<_> = std::env::args_os().skip(1).map(PathBuf::from).collect();
    let usage = "usage: render <KingyGM.kgm> <song.mid> <output.wav> [drum-room-percent]";
    let (bank, midi, wav, room) = match arguments.as_slice() {
        [bank, midi, wav] => (bank, midi, wav, None),
        [bank, midi, wav, room] => (bank, midi, wav, Some(room)),
        _ => return Err(usage.into()),
    };
    let bank = Bank::parse(&fs::read(bank)?).ok_or("invalid KingyGM bank")?;
    let midi = Song::parse(&fs::read(midi)?).ok_or("invalid MIDI file")?;
    let mut player = match room {
        Some(room) => {
            let amount = room.to_str().ok_or(usage)?.parse::<u8>()?;
            if amount > 100 {
                return Err("drum room must be between 0 and 100".into());
            }
            Playback::with_drum_room(bank, midi, amount)
        }
        None => Playback::new(bank, midi),
    }.ok_or("could not allocate KingyGM")?;
    let size = u32::try_from(player.length() * 4 + 36)?;
    let mut out = BufWriter::new(File::create(wav)?);
    out.write_all(b"RIFF")?;
    out.write_all(&size.to_le_bytes())?;
    out.write_all(b"WAVEfmt \x10\0\0\0\x01\0\x02\0")?;
    out.write_all(&(AUDIO_RATE as u32).to_le_bytes())?;
    out.write_all(&((AUDIO_RATE * 4) as u32).to_le_bytes())?;
    out.write_all(b"\x04\0\x10\0data")?;
    out.write_all(&(size - 36).to_le_bytes())?;
    let mut audio = [[0; 2]; 2048];
    while player.position() < player.length() {
        let frames = player.render(&mut audio);
        for stereo in &audio[..frames] {
            for sample in stereo {
                out.write_all(&sample.to_le_bytes())?;
            }
        }
    }
    out.flush()?;
    Ok(())
}
