use alloc::vec::Vec;

use crate::AUDIO_RATE;

pub struct Song {
    pub(crate) events: Vec<TimedEvent>,
    pub(crate) end: usize,
}

pub(crate) struct TimedEvent {
    pub(crate) frame: usize,
    pub(crate) message: Message,
}

struct Event {
    tick: u64,
    order: usize,
    message: Message,
}

pub(crate) enum Message {
    Tempo(u32),
    NoteOn(u8, u8, u8),
    NoteOff(u8, u8),
    Program(u8, u8),
    Control(u8, u8, u8),
    Pitch(u8, i16),
    Pressure(u8, u8),
    Reset,
}

impl Song {
    pub fn parse(file: &[u8]) -> Option<Self> {
        let mut file = Reader(file);
        let (tag, header) = file.chunk()?;
        if tag != b"MThd" {
            return None;
        }
        let mut header = Reader(header);
        let format = header.u16()?;
        let tracks = header.u16()?;
        if tracks == 0 || format > 1 || (format == 0 && tracks != 1) {
            return None;
        }
        let mut clock = Clock::new(header.u16()?)?;
        let mut events = Vec::new();
        let mut end_tick = 0;
        let mut read_tracks = 0;
        while read_tracks < tracks {
            let (tag, track) = file.chunk()?;
            if tag == b"MTrk" {
                end_tick = end_tick.max(read_track(track, &mut events)?);
                read_tracks += 1;
            }
        }
        events.sort_unstable_by_key(|event| (event.tick, event.order));

        let mut timed = Vec::new();
        timed.try_reserve_exact(events.len()).ok()?;
        for event in events {
            let frame = clock.advance(event.tick)?;
            match event.message {
                Message::Tempo(tempo) if clock.metrical => clock.numerator = u64::from(tempo) * AUDIO_RATE as u64,
                Message::Tempo(_) => {}
                message => timed.push(TimedEvent { frame, message }),
            }
        }
        Some(Self { events: timed, end: clock.advance(end_tick)? })
    }
}

struct Clock {
    metrical: bool,
    numerator: u64,
    denominator: u64,
    tick: u64,
    remainder: u64,
    frame: usize,
}

impl Clock {
    fn new(division: u16) -> Option<Self> {
        let [high, low] = division.to_be_bytes();
        let metrical = high < 128;
        let (numerator, denominator) = if metrical {
            (500_000 * AUDIO_RATE as u64, u64::from(division) * 1_000_000)
        } else {
            let (rate, scale) = match high as i8 {
                -24 => (24, 1),
                -25 => (25, 1),
                -29 => (30_000, 1001),
                -30 => (30, 1),
                _ => return None,
            };
            (AUDIO_RATE as u64 * scale, rate * u64::from(low))
        };
        (denominator != 0).then_some(Self { metrical, numerator, denominator, tick: 0, remainder: 0, frame: 0 })
    }

    fn advance(&mut self, tick: u64) -> Option<usize> {
        let elapsed = u128::from(tick - self.tick) * u128::from(self.numerator) + u128::from(self.remainder);
        let frames = usize::try_from(elapsed / u128::from(self.denominator)).ok()?;
        self.tick = tick;
        self.remainder = (elapsed % u128::from(self.denominator)) as u64;
        self.frame = self.frame.checked_add(frames)?;
        // Player の進捗とシークの計算に余裕を持たせる（約24時間）。
        (self.frame <= u32::MAX as usize).then_some(self.frame)
    }
}

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, len: usize) -> Option<&'a [u8]> {
        let (value, rest) = self.0.split_at_checked(len)?;
        self.0 = rest;
        Some(value)
    }

    fn byte(&mut self) -> Option<u8> {
        Some(self.take(1)?[0])
    }

    fn u16(&mut self) -> Option<u16> {
        Some(u16::from_be_bytes(self.take(2)?.try_into().ok()?))
    }

    fn chunk(&mut self) -> Option<(&'a [u8], &'a [u8])> {
        let tag = self.take(4)?;
        let len = u32::from_be_bytes(self.take(4)?.try_into().ok()?);
        Some((tag, self.take(len as usize)?))
    }

    fn vlq(&mut self) -> Option<usize> {
        let mut value = 0;
        for _ in 0..4 {
            let byte = self.byte()?;
            value = (value << 7) | usize::from(byte & 127);
            if byte < 128 {
                return Some(value);
            }
        }
        None
    }

    fn data(&mut self) -> Option<u8> {
        let byte = self.byte()?;
        (byte < 128).then_some(byte)
    }
}

fn read_track(track: &[u8], events: &mut Vec<Event>) -> Option<u64> {
    let mut track = Reader(track);
    let mut tick = 0u64;
    let mut running = 0;
    loop {
        tick = tick.checked_add(track.vlq()? as u64)?;
        let next = *track.0.first()?;
        let status = if next >= 128 { track.byte()? } else { running };
        running = if status < 0xf0 { status } else { 0 };
        let message = match status {
            0x80..=0xef => {
                let channel = status & 15;
                let a = track.data()?;
                let b = if matches!(status >> 4, 0xc | 0xd) { 0 } else { track.data()? };
                match status >> 4 {
                    0x8 => Message::NoteOff(channel, a),
                    0x9 if b == 0 => Message::NoteOff(channel, a),
                    0x9 => Message::NoteOn(channel, a, b),
                    0xb if matches!(a, 1 | 6 | 7 | 10 | 11 | 38 | 64 | 71 | 74 | 91 | 93 | 98..=101 | 120 | 121 | 123..=127) => {
                        Message::Control(channel, a, b)
                    }
                    0xc => Message::Program(channel, a),
                    0xd => Message::Pressure(channel, a),
                    0xe => Message::Pitch(channel, i16::from(a) + 128 * i16::from(b) - 8192),
                    _ => continue,
                }
            }
            0xf0 | 0xf7 => {
                let len = track.vlq()?;
                let data = track.take(len)?;
                if status == 0xf0 && matches!(data, [0x7e, _, 0x09, 0x01, 0xf7]) {
                    Message::Reset
                } else {
                    continue;
                }
            }
            0xff => {
                let kind = track.byte()?;
                let len = track.vlq()?;
                let data = track.take(len)?;
                match (kind, data) {
                    (0x2f, []) => return Some(tick),
                    (0x51, &[a, b, c]) => {
                        let tempo = u32::from_be_bytes([0, a, b, c]);
                        if tempo == 0 {
                            return None;
                        }
                        Message::Tempo(tempo)
                    }
                    _ => continue,
                }
            }
            _ => return None,
        };
        events.try_reserve(1).ok()?;
        events.push(Event { tick, order: events.len(), message });
    }
}
