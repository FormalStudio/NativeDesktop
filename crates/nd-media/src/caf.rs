//! Reads CAF, what an iPhone keeps a voice message in, and says the same as an MP4: a header made
//! here and, behind it, the packets as they stand in the file. GStreamer has no reader for CAF. The
//! one of MP4 is on the guard's list already, takes the same three formats of sound and seeks.

use std::fs::File;
use std::io;
use std::os::unix::fs::FileExt;

use crate::source::Source;

pub const MARK: &[u8] = b"caff";

const NOT_WHOLE: &str = "a CAF file that is not whole";
const NOT_PLAYED: &str = "a CAF file of a kind that is not played";

const CHANNELS: u32 = 8;
const RATES: std::ops::RangeInclusive<u32> = 1000..=384_000;
/// Chunks in front of the last one that counts.
const CHUNKS: usize = 1000;
/// Packets that are listed: about six hours of AAC, or of Opus in the usual packets of 20 ms.
const PACKETS: u64 = 1 << 20;
/// Bytes of one, more than AAC with eight channels or the longest packet of Opus has.
const PACKET: u64 = 64 << 10;
const COOKIE: u64 = 4096;
/// Pieces a recording without packets is cut into, each a tenth of a second or longer.
const PIECES: u64 = 1 << 20;

struct Sound {
    rate: u32,
    kind: [u8; 4],
    flags: u32,
    packet: u32,
    frames: u32,
    channels: u32,
    bits: u32,
}

#[derive(Default)]
struct Table {
    /// The bytes of each packet, and the frames where they differ.
    sizes: Vec<u32>,
    frames: Vec<u32>,
    priming: u16,
}

fn bytes<const N: usize>(from: &[u8], at: usize) -> Option<[u8; N]> {
    from.get(at..at + N)?.try_into().ok()
}

fn number(from: &[u8], at: usize) -> Option<u32> {
    bytes(from, at).map(u32::from_be_bytes)
}

/// The recording in the first `most` bytes of `file`.
pub fn read(file: File, most: u64) -> Result<Source, String> {
    let length = file.metadata().map_err(|e| e.to_string())?.len().min(most);
    let part = |at: u64, count: u64| -> Result<Vec<u8>, String> {
        let mut bytes = vec![0; count as usize];
        file.read_exact_at(&mut bytes, at).map_err(|e| match e.kind() {
            io::ErrorKind::UnexpectedEof => NOT_WHOLE.to_owned(),
            _ => e.to_string(),
        })?;
        Ok(bytes)
    };
    let (mut sound, mut table, mut cookie, mut data) = (None, None, None, None);
    let mut at = 8;
    for _ in 0..CHUNKS {
        if at + 12 > length || (data.is_some() && table.is_some() && cookie.is_some()) {
            break;
        }
        let head = part(at, 12)?;
        let kind = &head[..4];
        let said = i64::from_be_bytes(bytes(&head, 4).ok_or(NOT_WHOLE)?);
        at += 12;
        let left = length - at;
        // The sound of a recording that was cut off is as long as what there is of it, and while one
        // is made its length is given as -1.
        let size = match u64::try_from(said) {
            Ok(size) if size <= left => size,
            Ok(_) if kind == b"data" => left,
            Err(_) if kind == b"data" && said == -1 => left,
            _ => return Err(NOT_WHOLE.into()),
        };
        match kind {
            b"desc" if sound.is_none() => sound = Some(Sound::read(&part(at, size.min(32))?).ok_or(NOT_PLAYED)?),
            b"pakt" if table.is_none() => {
                let sound = sound.as_ref().ok_or(NOT_WHOLE)?;
                // A packet takes at most five bytes for its size and as many for its frames.
                table = Some(Table::read(&part(at, size.min(24 + PACKETS * 10))?, sound).ok_or(NOT_WHOLE)?);
            }
            b"kuki" if cookie.is_none() => cookie = Some(part(at, size.min(COOKIE))?),
            // It starts with the number of times it was edited.
            b"data" if data.is_none() => data = Some((at + 4, size.checked_sub(4).ok_or(NOT_WHOLE)?)),
            _ => {}
        }
        at += size;
    }
    let sound = sound.ok_or(NOT_WHOLE)?;
    let (from, size) = data.ok_or(NOT_WHOLE)?;
    let (head, size) = sound.film(table.unwrap_or_default(), &cookie.unwrap_or_default(), size).ok_or(NOT_PLAYED)?;
    Ok(Source::new(head, file, from, size))
}

impl Sound {
    /// `None` for one that is not played.
    fn read(desc: &[u8]) -> Option<Self> {
        let rate = f64::from_be_bytes(bytes(desc, 0)?);
        let [flags, packet, frames, channels, bits] = [12, 16, 20, 24, 28].map(|at| number(desc, at));
        let sound = Self {
            // What is no number becomes 0.
            rate: rate as u32,
            kind: bytes(desc, 8)?,
            flags: flags?,
            packet: packet?,
            frames: frames?,
            channels: channels?,
            bits: bits?,
        };
        (RATES.contains(&sound.rate) && (1..=CHANNELS).contains(&sound.channels)).then_some(sound)
    }

    /// The head of an MP4 with `size` bytes of this sound behind it, and how many of them count.
    fn film(&self, mut table: Table, cookie: &[u8], size: u64) -> Option<(Vec<u8>, u64)> {
        if self.kind == *b"lpcm" {
            return self.plain(size);
        }
        // Every packet of a kind that says no more of them is as long as the others.
        if self.packet > 0 {
            let count = size / u64::from(self.packet);
            if count > PACKETS || u64::from(self.packet) > PACKET {
                return None;
            }
            table.sizes = vec![self.packet; count as usize];
            table.frames.clear();
        }
        // Those a cut-off recording has.
        let mut used = 0u64;
        let whole = table.sizes.iter().take_while(|n| {
            let with = used.checked_add(u64::from(**n)).filter(|with| *with <= size);
            used = with.unwrap_or(used);
            with.is_some()
        });
        let count = whole.count();
        table.sizes.truncate(count);
        let is_told = self.frames > 0 || table.frames.len() >= count;
        if count == 0 || !is_told || table.sizes.iter().any(|n| u64::from(*n) > PACKET) {
            return None;
        }
        let entry = match &self.kind {
            b"opus" if self.channels <= 2 => {
                let mut about = vec![0, self.channels as u8];
                about.extend(table.priming.to_be_bytes());
                about.extend(self.rate.to_be_bytes());
                about.extend([0; 3]);
                self.entry(b"Opus", &atom(b"dOps", &[&about]))
            }
            b"aac " | b"aach" | b"aacp" => {
                let config = specific(cookie).map(<[u8]>::to_vec).or_else(|| self.config())?;
                let config = tagged(5, &config);
                let decoder = tagged(4, &[&[0x40, 0x15][..], &[0; 11], &config].concat());
                let stream = tagged(3, &[&[0; 3][..], &decoder, &[6, 1, 2]].concat());
                self.entry(b"mp4a", &atom(b"esds", &[&[0; 4], &stream]))
            }
            _ => return None,
        };
        let mut times: Vec<(u32, u32)> = Vec::new();
        for i in 0..count {
            let frames = if self.frames > 0 { self.frames } else { table.frames[i] };
            match times.last_mut() {
                Some((alike, last)) if *last == frames => *alike += 1,
                _ => times.push((1, frames)),
            }
        }
        let count = count as u32;
        let sizes = [0, count].into_iter().chain(table.sizes).flat_map(u32::to_be_bytes).collect::<Vec<u8>>();
        Some((self.head(&entry, &times, &sizes, &[(1, count)], &[0], used), used))
    }

    /// The same for sound that is not packed.
    fn plain(&self, size: u64) -> Option<(Vec<u8>, u64)> {
        let (is_float, is_little) = (self.flags & 1 != 0, self.flags & 2 != 0);
        let name = match (is_float, self.bits) {
            (false, 16) if is_little => b"sowt",
            (false, 16) => b"twos",
            (false, 24) => b"in24",
            (false, 32) => b"in32",
            (true, 32) => b"fl32",
            (true, 64) => b"fl64",
            _ => return None,
        };
        let frame = self.channels.checked_mul(self.bits)? / 8;
        if self.packet != frame || self.frames != 1 {
            return None;
        }
        let count = size / u64::from(frame);
        let all = u32::try_from(count).ok().filter(|n| *n > 0)?;
        let piece = u64::from(self.rate / 10).max(count.div_ceil(PIECES));
        let pieces = count.div_ceil(piece);
        let starts: Vec<u64> = (0..pieces).map(|i| i * piece * u64::from(frame)).collect();
        let last = (count - (pieces - 1) * piece) as u32;
        let runs = match pieces {
            1 => vec![(1, last)],
            _ if u64::from(last) == piece => vec![(1, piece as u32)],
            _ => vec![(1, piece as u32), (pieces as u32, last)],
        };
        let order = atom(b"enda", &[&u16::from(is_little).to_be_bytes()]);
        let wave = atom(b"wave", &[&atom(b"frma", &[name]), &order, &atom(&[0; 4], &[])]);
        let entry = self.plain_entry(name, &wave);
        let used = count.checked_mul(u64::from(frame))?;
        let sizes = [frame, all].map(u32::to_be_bytes).concat();
        Some((self.head(&entry, &[(all, 1)], &sizes, &runs, &starts, used), used))
    }

    /// The configuration of AAC without a cookie.
    fn config(&self) -> Option<Vec<u8>> {
        const RATES: [u32; 13] =
            [96_000, 88_200, 64_000, 48_000, 44_100, 32_000, 24_000, 22_050, 16_000, 12_000, 11_025, 8000, 7350];
        let rate = RATES.iter().position(|rate| *rate == self.rate)? as u16;
        let channels = if self.channels == 8 { 7 } else { self.channels as u16 };
        (self.kind == *b"aac ").then(|| (2 << 11 | rate << 7 | channels << 3).to_be_bytes().to_vec())
    }

    /// The description of the sound, with what its format adds to it.
    fn entry(&self, name: &[u8; 4], more: &[u8]) -> Vec<u8> {
        let channels = (self.channels as u16).to_be_bytes();
        // The rate has sixteen bits here. Of packed sound the format says it as well.
        let rate = (self.rate.min(0xffff) << 16).to_be_bytes();
        atom(name, &[&[0; 6], &[0, 1], &[0; 8], &channels, &[0, 16], &[0; 4], &rate, more])
    }

    /// That of sound that is not packed, in the version of QuickTime's that has room for any rate.
    fn plain_entry(&self, name: &[u8; 4], more: &[u8]) -> Vec<u8> {
        let word = |n: u32| n.to_be_bytes();
        let numbers = [self.channels, 0x7f00_0000, self.bits, self.flags, self.bits / 8, 1].map(word).concat();
        let rate = f64::from(self.rate).to_be_bytes();
        let fixed: &[u8] = &[0, 3, 0, 16, 0xff, 0xfe, 0, 0, 0, 1, 0, 0];
        atom(name, &[&[0; 6], &[0, 1], &[0, 2], &[0; 6], fixed, &word(72), &rate, &numbers, more])
    }

    /// Everything in front of the sound. `starts` are where its pieces start in it.
    fn head(
        &self,
        entry: &[u8],
        times: &[(u32, u32)],
        sizes: &[u8],
        runs: &[(u32, u32)],
        starts: &[u64],
        size: u64,
    ) -> Vec<u8> {
        let word = |n: u32| n.to_be_bytes();
        let lengths = times.iter().map(|(count, each)| u64::from(*count) * u64::from(*each));
        let frames = lengths.fold(0, u64::saturating_add);
        let long = u32::try_from(frames).unwrap_or(u32::MAX);
        const SQUARE: [u32; 9] = [0x10000, 0, 0, 0, 0x10000, 0, 0, 0, 0x4000_0000];
        let square = SQUARE.map(word).concat();
        let clock = [word(self.rate), word(long)].concat();
        const ONE: [u8; 8] = 1u64.to_be_bytes();
        let times = table(b"stts", times.iter().map(|(n, each)| [*n, *each]));
        let runs = table(b"stsc", runs.iter().map(|(first, n)| [*first, *n, 1]));
        let build = |from: u64| {
            let starts = starts.iter().map(|at| at + from).map(|at| [(at >> 32) as u32, at as u32]);
            let tables = atom(
                b"stbl",
                &[
                    &atom(b"stsd", &[&ONE, entry]),
                    &times,
                    &runs,
                    &atom(b"stsz", &[&[0; 4], sizes]),
                    &table(b"co64", starts),
                ],
            );
            let own = atom(b"url ", &[&word(1)]);
            let data = atom(b"dinf", &[&atom(b"dref", &[&ONE, &own])]);
            let info = atom(b"minf", &[&atom(b"smhd", &[&[0; 8]]), &data, &tables]);
            let media = atom(
                b"mdia",
                &[
                    &atom(b"mdhd", &[&[0; 12], &clock, &[0x55, 0xc4, 0, 0]]),
                    &atom(b"hdlr", &[&[0; 8], b"soun", &[0; 13]]),
                    &info,
                ],
            );
            let about = [&word(7)[..], &[0; 8], &word(1), &[0; 4], &word(long), &[0; 8], &[0, 0, 0, 0, 1, 0, 0, 0]];
            let track = atom(b"trak", &[&atom(b"tkhd", &[&about.concat(), &square, &[0; 8]]), &media]);
            let film = [&[0; 12][..], &clock, &word(0x10000), &[1, 0], &[0; 10], &square, &[0; 24], &word(2)];
            let film = atom(b"moov", &[&atom(b"mvhd", &[&film.concat()]), &track]);
            let sound = [&word(1)[..], b"mdat", &(size + 16).to_be_bytes()].concat();
            [atom(b"ftyp", &[b"qt  ", &word(0), b"qt  "]), film, sound].concat()
        };
        // It is as long whatever it says of where the sound starts, which is right behind it.
        let length = build(0).len() as u64;
        build(length)
    }
}

impl Table {
    /// `None` for one that ends in the middle or lists more than is played.
    fn read(pakt: &[u8], sound: &Sound) -> Option<Self> {
        let count = u64::from_be_bytes(bytes(pakt, 0)?);
        let priming = number(pakt, 16)?;
        let mut table = Self { priming: u16::try_from(priming).unwrap_or(0), ..Self::default() };
        if count > PACKETS {
            return None;
        }
        let mut rest = pakt.get(24..)?.iter();
        let mut next = || {
            let mut n = 0u32;
            loop {
                let byte = *rest.next()?;
                n = n.checked_mul(128)? | u32::from(byte & 0x7f);
                if byte & 0x80 == 0 {
                    return Some(n);
                }
            }
        };
        for _ in 0..count {
            if sound.packet == 0 {
                table.sizes.push(next()?);
            }
            if sound.frames == 0 {
                table.frames.push(next()?);
            }
        }
        Some(table)
    }
}

fn atom(name: &[u8; 4], parts: &[&[u8]]) -> Vec<u8> {
    let length = 8 + parts.iter().map(|part| part.len()).sum::<usize>();
    let mut atom = Vec::with_capacity(length);
    atom.extend((length as u32).to_be_bytes());
    atom.extend(name);
    parts.iter().for_each(|part| atom.extend(*part));
    atom
}

/// An atom that lists `rows`, in one piece: there may be a million of them.
fn table<const N: usize>(name: &[u8; 4], rows: impl ExactSizeIterator<Item = [u32; N]>) -> Vec<u8> {
    let length = 16 + rows.len() * N * 4;
    let mut table = Vec::with_capacity(length);
    table.extend((length as u32).to_be_bytes());
    table.extend(name);
    table.extend([0; 4]);
    table.extend((rows.len() as u32).to_be_bytes());
    rows.for_each(|row| table.extend(row.iter().flat_map(|n| n.to_be_bytes())));
    table
}

/// A descriptor of MPEG-4, with its length in four bytes.
fn tagged(tag: u8, body: &[u8]) -> Vec<u8> {
    let n = body.len();
    let length = [21, 14, 7, 0].map(|by| (n >> by) as u8 & 0x7f | if by > 0 { 0x80 } else { 0 });
    [&[tag][..], &length, body].concat()
}

/// The configuration of AAC in a file's cookie, which is a stream's descriptor.
fn specific(cookie: &[u8]) -> Option<&[u8]> {
    let mut rest = cookie;
    for (tag, skipped) in [(3, 3), (4, 13), (5, 0)] {
        let mut body = rest.strip_prefix(&[tag])?;
        let mut length = 0;
        for _ in 0..4 {
            let (byte, after) = body.split_first()?;
            (length, body) = (length << 7 | usize::from(byte & 0x7f), after);
            if byte & 0x80 == 0 {
                break;
            }
        }
        rest = body.get(..length)?.get(skipped..)?;
    }
    (2..=64).contains(&rest.len()).then_some(rest)
}
