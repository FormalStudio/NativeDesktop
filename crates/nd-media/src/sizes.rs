//! The sizes a film's own bytes ask a decoder to make room for. A parser goes by the last header
//! it met and a container by what it was told, while a decoder follows the header each picture
//! names, so all of them are read here, before a decoder has them. A header that cannot be read
//! counts as [`TOO_LARGE`], since a decoder may still find a size in it.

/// More than any cap.
pub(crate) const TOO_LARGE: i64 = i64::MAX;

/// Bytes of a parameter set, whose size stands in the first hundred.
const LONGEST_SET: usize = 4096;

/// Reads the size headers of one stream.
pub(crate) struct Reader {
    codec: Codec,
    /// Bytes of the length in front of each NAL unit. `None` in a stream of start codes.
    framed: Option<usize>,
    /// There is no record of those lengths, so a decoder looks for start codes whatever the caps say.
    is_vague: bool,
    /// Start codes came in place of the lengths, and libavcodec goes by them until lengths are back.
    is_switched: bool,
    /// What an MPEG-2 sequence extension adds to.
    base: (i64, i64),
    sequence: Option<Sequence>,
    largest: i64,
}

#[derive(Clone, Copy, PartialEq)]
enum Codec {
    H264,
    H265,
    Mpeg2,
    Mpeg4,
    Jpeg,
    Vp8,
    Vp9,
    Av1,
    /// One whose size is the container's to tell.
    Other,
}

impl Reader {
    /// `format`, `version` and `layout` are the name, `mpegversion` and `stream-format` of the
    /// stream's caps, and `private` their `codec_data`.
    pub fn new(format: &str, version: i32, layout: &str, private: &[u8]) -> Self {
        let codec = match format {
            "video/x-h264" => Codec::H264,
            "video/x-h265" => Codec::H265,
            "video/mpeg" if version < 4 => Codec::Mpeg2,
            "video/mpeg" | "video/x-divx" | "video/x-xvid" => Codec::Mpeg4,
            "image/jpeg" => Codec::Jpeg,
            "video/x-vp8" => Codec::Vp8,
            "video/x-vp9" => Codec::Vp9,
            "video/x-av1" => Codec::Av1,
            _ => Codec::Other,
        };
        let mut reader =
            Self { codec, framed: None, is_vague: false, is_switched: false, base: (0, 0), sequence: None, largest: 0 };
        match codec {
            Codec::H264 | Codec::H265 => {
                reader.framed = reader.record(private);
                if reader.framed.is_none() {
                    // libde265, and libavcodec before 6.1, take any of these for an hvcC, whatever its version.
                    if codec == Codec::H265 && matches!(private, [a, b, c, _, ..] if *a > 0 || *b > 0 || *c > 1) {
                        reader.refuse();
                    }
                    reader.coded_units(private);
                    reader.framed = (!matches!(layout, "" | "byte-stream")).then_some(4);
                    reader.is_vague = true;
                }
            }
            Codec::Av1 => reader.obus(private.get(4..).unwrap_or_default()),
            Codec::Mpeg2 | Codec::Mpeg4 => reader.read(private),
            _ => {}
        }
        reader
    }

    /// Pixels of the largest picture asked for so far, `data` included.
    pub fn largest(&mut self, data: &[u8]) -> i64 {
        self.read(data);
        self.largest
    }

    /// The index of a VP9 superframe of one frame, for `data` that comes without any. libvpx goes on
    /// behind the end of such a frame, and what else is there has a size nothing told of.
    pub fn index(&self, data: &[u8]) -> Option<[u8; 6]> {
        const MARK: u8 = 0b1101_1000;
        let [a, b, c, d] = u32::try_from(data.len()).ok()?.to_le_bytes();
        (self.codec == Codec::Vp9 && indexed(data).is_none()).then_some([MARK, a, b, c, d, MARK])
    }

    fn found(&mut self, width: i64, height: i64) {
        self.largest = self.largest.max(width.saturating_mul(height));
    }

    fn refuse(&mut self) {
        self.largest = TOO_LARGE;
    }

    fn read(&mut self, data: &[u8]) {
        match self.codec {
            Codec::H264 | Codec::H265 => self.access_unit(data),
            Codec::Mpeg2 => starts(data).for_each(|unit| self.mpeg2(unit)),
            // A decoder reads one of these on into the next where it is cut short.
            Codec::Mpeg4 => starts(data).for_each(|unit| {
                let at = unit.as_ptr().addr() - data.as_ptr().addr();
                self.mpeg4(&data[at..]);
            }),
            Codec::Jpeg => {
                for at in data.windows(10) {
                    // F7 is that of JPEG-LS, which libavcodec reads as well.
                    let is_frame =
                        at[0] == 0xff && matches!(at[1], 0xc0..=0xcf | 0xf7) && !matches!(at[1], 0xc4 | 0xc8 | 0xcc);
                    if is_frame && usize::from(at[2]) << 8 | usize::from(at[3]) == 8 + 3 * usize::from(at[9]) {
                        let side = |i: usize| i64::from(u16::from_be_bytes([at[i], at[i + 1]]));
                        self.found(side(5), side(7));
                    }
                }
            }
            Codec::Vp8 => {
                if let Some(&[first, _, _, _, _, _, a, b, c, d]) = data.first_chunk()
                    && first & 1 == 0
                {
                    let side = |low, high| i64::from(u16::from_le_bytes([low, high]) & 0x3fff);
                    self.found(side(a, b), side(c, d));
                }
            }
            Codec::Vp9 => {
                for frame in superframe(data) {
                    if let Some((width, height)) = vp9(frame) {
                        self.found(width, height);
                    }
                }
            }
            Codec::Av1 => self.obus(data),
            Codec::Other => {}
        }
    }

    /// Measures every unit of an `avcC` or `hvcC`, in whichever array it is, and tells the length of
    /// the lengths. One that is cut short or has a unit where it does not belong is refused.
    fn record(&mut self, data: &[u8]) -> Option<usize> {
        let is_record = match (self.codec, data) {
            (Codec::H264, [version, ..]) => *version == 1,
            (_, [version, a, b, ..]) => data.len() >= 23 && (*version == 1 || *version == 0 && (*a > 0 || *b > 1)),
            _ => false,
        };
        if !is_record {
            return None;
        }
        let length = data.get(if self.codec == Codec::H264 { 4 } else { 21 });
        if self.record_units(data).is_none() {
            self.refuse();
        }
        Some(usize::from(length.unwrap_or(&3) & 3) + 1)
    }

    fn record_units(&mut self, data: &[u8]) -> Option<()> {
        fn take<'a>(rest: &mut &'a [u8], count: usize) -> Option<&'a [u8]> {
            let (taken, after) = rest.split_at_checked(count)?;
            *rest = after;
            Some(taken)
        }
        let long = |bytes: &[u8]| bytes.iter().fold(0, |n, b| n << 8 | usize::from(*b));
        let mut rest = data;
        if self.codec == Codec::H264 {
            take(&mut rest, 5)?;
            for (mask, kinds) in [(0x1f, &[7, 13, 15][..]), (0xff, &[8])] {
                for _ in 0..take(&mut rest, 1)?[0] & mask {
                    let length = long(take(&mut rest, 2)?);
                    let unit = take(&mut rest, length)?;
                    if unit.first().is_some_and(|head| !kinds.contains(&(head & 0x1f))) {
                        return None;
                    }
                    self.units(unit);
                }
            }
        } else {
            take(&mut rest, 22)?;
            for _ in 0..take(&mut rest, 1)?[0] {
                take(&mut rest, 1)?;
                for _ in 0..long(take(&mut rest, 2)?) {
                    let length = long(take(&mut rest, 2)?);
                    self.units(take(&mut rest, length)?);
                }
            }
        }
        Some(())
    }

    fn access_unit(&mut self, data: &[u8]) {
        let word =
            |at: usize| data.get(at..at + 4).map_or(0, |b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]) as usize);
        // How libavcodec tells the two apart. No lengths make sense in the one, for any decoder.
        let is_coded = data.len() > 8 && word(0) == 1 && word(5) > data.len();
        if is_coded {
            self.is_switched = true;
        } else if (2..=data.len()).contains(&word(0)) {
            self.is_switched = false;
        }
        if self.is_vague || self.is_switched {
            self.coded_units(data);
        }
        let Some(size) = self.framed.filter(|size| *size != 4 || !is_coded) else { return };
        self.framed_units(data, size);
        // It also reads a decoder record in place of a picture.
        if self.codec == Codec::H264 && data.len() > 6 && data[0] == 1 && data[2] == 0 && data[4] & 0xfc == 0xfc {
            // One that changes the length of the lengths leaves two ways to read what follows.
            if self.record(data) != Some(size) {
                self.refuse();
            }
        }
    }

    /// Units behind lengths, up to one that is longer than what is left, where decoders stop.
    fn framed_units(&mut self, mut data: &[u8], size: usize) {
        while data.len() > size {
            let length = data[..size].iter().fold(0usize, |n, b| n << 8 | usize::from(*b));
            let Some((unit, rest)) = data[size..].split_at_checked(length) else { return };
            self.units(unit);
            data = rest;
        }
    }

    fn coded_units(&mut self, data: &[u8]) {
        starts(data).for_each(|unit| self.unit(unit));
    }

    /// The NAL unit `data` starts with, and any behind a start code within it: a length may
    /// cover several.
    fn units(&mut self, data: &[u8]) {
        let first = starts(data).next().map_or(data.len(), |u| u.as_ptr().addr() - data.as_ptr().addr() - 3);
        self.unit(&data[..first]);
        self.coded_units(data);
    }

    fn unit(&mut self, unit: &[u8]) {
        let size = match (self.codec, unit) {
            (Codec::H264, [head, body @ ..]) if matches!(head & 0x1f, 7 | 15) => {
                // libavcodec reads one it cannot make sense of again, escapes and all.
                unescape(body).and_then(|plain| Some(h264(&plain)?.max(h264(body)?)))
            }
            // Those of a second view too, which take the place of the first one's of the same number.
            (Codec::H265, [head, layer, body @ ..]) if head >> 1 & 0x3f == 33 => {
                let is_first = head & 1 == 0 && layer >> 3 == 0;
                unescape(body).and_then(|plain| h265(&plain, is_first))
            }
            _ => return,
        };
        self.largest = self.largest.max(size.unwrap_or(TOO_LARGE));
    }

    fn mpeg2(&mut self, unit: &[u8]) {
        let Some((code, body)) = unit.split_first() else { return };
        let mut b = Bits::new(body);
        match code {
            0xb3 => {
                let width = b.get(12);
                self.base = (width, b.get(12));
                self.found(self.base.0, self.base.1);
            }
            0xb5 if b.get(4) == 1 => {
                b.skip(8 + 1 + 2);
                // On top of those of an earlier extension.
                self.base.0 |= b.get(2) << 12;
                self.base.1 |= b.get(2) << 12;
                self.found(self.base.0, self.base.1);
            }
            _ => {}
        }
    }

    fn mpeg4(&mut self, unit: &[u8]) {
        let Some((code, body)) = unit.split_first() else { return };
        // The studio profile has headers of its own.
        if *code == 0xb0 && body.first().is_some_and(|p| p >> 4 == 0xe) {
            self.refuse();
        }
        if !(0x20..0x30).contains(code) {
            return;
        }
        let mut b = Bits::new(body);
        b.skip(1);
        if matches!(b.get(8), 0xe | 0xf) {
            self.refuse();
        }
        let version = if b.flag() { b.get(7) >> 3 } else { 1 };
        if b.get(4) == 15 {
            b.skip(16);
        }
        if b.flag() {
            b.skip(3);
            if b.flag() {
                b.skip(79);
            }
        }
        let shape = b.get(2);
        if shape == 3 && version != 1 {
            b.skip(4);
        }
        b.skip(1);
        let ticks = b.get(16);
        b.skip(1);
        if b.flag() {
            b.skip((ticks - 1).max(1).ilog2() as usize + 1);
        }
        if shape == 0 {
            b.skip(1);
            let width = b.get(13);
            b.skip(1);
            self.found(width, b.get(13));
        }
    }

    fn obus(&mut self, mut data: &[u8]) {
        while let [head, rest @ ..] = data {
            let rest = if head & 4 != 0 { rest.get(1..).unwrap_or_default() } else { rest };
            let (length, rest) = if head & 2 != 0 { leb128(rest) } else { (rest.len(), rest) };
            let (obu, next) = rest.split_at(length.min(rest.len()));
            match head >> 3 & 0xf {
                1 => match Sequence::read(obu) {
                    Some(sequence) => {
                        self.found(sequence.width, sequence.height);
                        self.sequence = Some(sequence);
                    }
                    None => self.refuse(),
                },
                3 | 6 | 7 => {
                    // A frame may have a size of its own, up to what the bits given for it hold.
                    if let Some(s) = &self.sequence
                        && s.has_own_size(obu)
                    {
                        self.found(1 << s.bits.0, 1 << s.bits.1);
                    }
                }
                _ => {}
            }
            data = next;
        }
    }
}

/// What follows each `00 00 01`, up to the next.
fn starts(data: &[u8]) -> impl Iterator<Item = &[u8]> {
    let next = |from: usize| {
        let mut at = from;
        while let Some(&[a, b, c]) = data.get(at..at + 3).and_then(|w| w.first_chunk()) {
            if c > 1 {
                at += 3;
            } else if (a, b, c) == (0, 0, 1) {
                return Some(at);
            } else {
                at += 1;
            }
        }
        None
    };
    let mut start = next(0);
    std::iter::from_fn(move || {
        let from = start? + 3;
        start = next(from);
        Some(&data[from..start.unwrap_or(data.len())])
    })
}

/// A parameter set without its escapes. `None` for one that is longer than is read, or that has the
/// two zeros and a two at which some decoders end it.
fn unescape(data: &[u8]) -> Option<Vec<u8>> {
    if data.len() > LONGEST_SET {
        return None;
    }
    let mut out = Vec::with_capacity(data.len());
    let mut zeros = 0;
    for &byte in data {
        if zeros >= 2 && byte == 2 {
            return None;
        }
        if zeros >= 2 && byte == 3 {
            zeros = 0;
            continue;
        }
        zeros = if byte == 0 { zeros + 1 } else { 0 };
        out.push(byte);
    }
    Some(out)
}

fn h264(sps: &[u8]) -> Option<i64> {
    match sps.first()? {
        // libavcodec and GStreamer do not agree on whether these have the fields of the high ones.
        134 | 135 | 138 | 139 | 144 => Some(h264_as(sps, true)?.max(h264_as(sps, false)?)),
        profile => h264_as(sps, matches!(profile, 100 | 110 | 122 | 244 | 44 | 83 | 86 | 118 | 128)),
    }
}

fn h264_as(sps: &[u8], is_high: bool) -> Option<i64> {
    let mut b = Bits::new(sps);
    b.skip(24);
    b.golomb()?;
    if is_high {
        let chroma = b.golomb()?;
        if chroma == 3 {
            b.skip(1);
        }
        b.golomb()?;
        b.golomb()?;
        b.skip(1);
        if b.flag() {
            for list in 0..if chroma == 3 { 12 } else { 8 } {
                if !b.flag() {
                    continue;
                }
                let (mut last, mut next) = (8, 8);
                for _ in 0..if list < 6 { 16 } else { 64 } {
                    if next != 0 {
                        let code = b.golomb()?;
                        let delta = if code & 1 == 1 { (code + 1) / 2 } else { -(code / 2) };
                        next = (last + delta) & 0xff;
                    }
                    if next != 0 {
                        last = next;
                    }
                }
            }
        }
    }
    b.golomb()?;
    match b.golomb()? {
        0 => {
            b.golomb()?;
        }
        1 => {
            b.skip(1);
            b.golomb()?;
            b.golomb()?;
            for _ in 0..b.golomb().filter(|count| *count <= 255)? {
                b.golomb()?;
            }
        }
        _ => {}
    }
    b.golomb()?;
    b.skip(1);
    let width = b.golomb()? + 1;
    let height = b.golomb()? + 1;
    let fields = if b.flag() { 1 } else { 2 };
    b.is_whole().then(|| (width * 16).saturating_mul(height * 16 * fields))
}

fn h265(sps: &[u8], is_first: bool) -> Option<i64> {
    let mut b = Bits::new(sps);
    b.skip(4);
    let layers = b.get(3);
    // The size stands in another parameter set.
    if layers == 7 && !is_first {
        return None;
    }
    b.skip(1 + 88 + 8);
    let present: Vec<_> = (0..layers).map(|_| (b.flag(), b.flag())).collect();
    if layers > 0 {
        b.skip(2 * (8 - layers as usize));
    }
    for (profile, level) in present {
        b.skip(if profile { 88 } else { 0 } + if level { 8 } else { 0 });
    }
    b.golomb()?;
    if b.golomb()? == 3 {
        b.skip(1);
    }
    let size = b.golomb()?.saturating_mul(b.golomb()?);
    b.is_whole().then_some(size)
}

/// The frames of a VP9 superframe, or the one frame `data` is.
fn superframe(data: &[u8]) -> Vec<&[u8]> {
    indexed(data).unwrap_or_else(|| vec![data])
}

fn indexed(data: &[u8]) -> Option<Vec<&[u8]>> {
    let mark = *data.last().filter(|m| **m & 0xe0 == 0xc0)?;
    let (count, size) = (usize::from(mark & 7) + 1, usize::from(mark >> 3 & 3) + 1);
    let index = data.len().checked_sub(2 + count * size).filter(|i| data[*i] == mark)?;
    let mut rest = &data[..index];
    let lengths = data[index + 1..data.len() - 1].chunks(size);
    let frames = lengths
        .map(|bytes| {
            let length = bytes.iter().rev().fold(0usize, |n, b| n << 8 | usize::from(*b));
            let (frame, after) = rest.split_at(length.min(rest.len()));
            rest = after;
            frame
        })
        .collect();
    Some(frames)
}

/// The size in a VP9 frame's header. `None` where it is that of an earlier frame.
fn vp9(frame: &[u8]) -> Option<(i64, i64)> {
    let mut b = Bits::new(frame);
    if b.get(2) != 2 {
        return None;
    }
    let profile = b.get(1) | b.get(1) << 1;
    if profile == 3 {
        b.skip(1);
    }
    if b.flag() {
        return None;
    }
    let color = |b: &mut Bits| {
        if profile >= 2 {
            b.skip(1);
        }
        if b.get(3) != 7 {
            b.skip(1 + if profile & 1 == 1 { 3 } else { 0 });
        } else if profile & 1 == 1 {
            b.skip(1);
        }
    };
    let (is_inter, is_shown, is_resilient) = (b.flag(), b.flag(), b.flag());
    if !is_inter {
        b.skip(24);
        color(&mut b);
    } else {
        let is_intra_only = !is_shown && b.flag();
        if !is_resilient {
            b.skip(2);
        }
        if is_intra_only {
            b.skip(24);
            if profile > 0 {
                color(&mut b);
            }
            b.skip(8);
        } else {
            b.skip(8 + 3 * 4);
            if (0..3).any(|_| b.flag()) {
                return None;
            }
        }
    }
    let size = (b.get(16) + 1, b.get(16) + 1);
    Some(if b.is_whole() { size } else { (TOO_LARGE, 1) })
}

fn leb128(data: &[u8]) -> (usize, &[u8]) {
    let mut value = 0;
    for (i, byte) in data.iter().take(8).enumerate() {
        value |= usize::from(byte & 0x7f) << (7 * i);
        if byte & 0x80 == 0 {
            return (value, &data[i + 1..]);
        }
    }
    (usize::MAX, &[])
}

/// What an AV1 sequence header says, as far as a frame's size hangs on it.
struct Sequence {
    width: i64,
    height: i64,
    /// Bits of a width and of a height.
    bits: (u32, u32),
    is_still: bool,
    /// Bits of the time each shown frame gives.
    time: usize,
    /// Bits of a frame's number.
    number: usize,
    /// 2 where each frame says it for itself.
    screen: i64,
    whole: i64,
}

impl Sequence {
    /// `None` for one that is cut short.
    fn read(obu: &[u8]) -> Option<Self> {
        let mut b = Bits::new(obu);
        b.skip(3 + 1);
        let is_still = b.flag();
        let (mut model, mut time) = (None, 0);
        if is_still {
            b.skip(5);
        } else {
            if b.flag() {
                b.skip(64);
                let is_even = b.flag();
                if is_even {
                    b.variable();
                }
                if b.flag() {
                    model = Some(b.get(5) as usize + 1);
                    b.skip(32 + 5);
                    let bits = b.get(5) as usize + 1;
                    time = if is_even { 0 } else { bits };
                }
            }
            let has_delay = b.flag();
            for _ in 0..=b.get(5) {
                b.skip(12);
                if b.get(5) > 7 {
                    b.skip(1);
                }
                if let Some(bits) = model
                    && b.flag()
                {
                    b.skip(2 * bits + 1);
                }
                if has_delay && b.flag() {
                    b.skip(4);
                }
            }
        }
        let bits = (b.get(4) as u32 + 1, b.get(4) as u32 + 1);
        let width = b.get(bits.0 as usize) + 1;
        let height = b.get(bits.1 as usize) + 1;
        let mut number = 0;
        if !is_still && b.flag() {
            number = b.get(4) as usize + 2;
            number += b.get(3) as usize + 1;
        }
        b.skip(3);
        let (mut screen, mut whole) = (2, 2);
        if !is_still {
            b.skip(4);
            if b.flag() {
                b.skip(2);
            }
            if !b.flag() {
                screen = b.get(1);
            }
            if screen > 0 && !b.flag() {
                whole = b.get(1);
            }
        }
        b.is_whole().then_some(Self { width, height, bits, is_still, time, number, screen, whole })
    }

    /// Whether the frame of this header has a size of its own.
    fn has_own_size(&self, obu: &[u8]) -> bool {
        const KEY: i64 = 0;
        const SWITCH: i64 = 3;
        let mut b = Bits::new(obu);
        if self.is_still || b.flag() {
            return false;
        }
        let kind = b.get(2);
        let is_shown = b.flag();
        b.skip(if is_shown { self.time } else { 1 });
        if !(kind == SWITCH || kind == KEY && is_shown) {
            b.skip(1);
        }
        b.skip(1);
        let screen = if self.screen == 2 { b.get(1) } else { self.screen };
        if screen == 1 && self.whole == 2 {
            b.skip(1);
        }
        b.skip(self.number);
        kind == SWITCH || b.flag() || !b.is_whole()
    }
}

/// Bits from the highest of each byte down, zeros past the end.
struct Bits<'a> {
    data: &'a [u8],
    at: usize,
}

impl<'a> Bits<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, at: 0 }
    }

    /// Whether all that was read was there.
    fn is_whole(&self) -> bool {
        self.at <= self.data.len() * 8
    }

    fn get(&mut self, count: usize) -> i64 {
        (0..count).fold(0, |n, _| n << 1 | i64::from(self.flag()))
    }

    fn flag(&mut self) -> bool {
        let byte = self.data.get(self.at / 8).copied().unwrap_or_default();
        self.at += 1;
        byte >> (7 - (self.at - 1) % 8) & 1 == 1
    }

    fn skip(&mut self, count: usize) {
        self.at += count;
    }

    /// An unsigned Exp-Golomb code. `None` for one longer than 32 bits hold.
    fn golomb(&mut self) -> Option<i64> {
        let zeros = (0..32).position(|_| self.flag())?;
        Some((1 << zeros) - 1 + self.get(zeros))
    }

    /// AV1's code of the same kind, where 32 zeros stand for the largest number.
    fn variable(&mut self) {
        let mut zeros = 0;
        while !self.flag() {
            zeros += 1;
            if self.at / 8 >= self.data.len() {
                return;
            }
        }
        if zeros < 32 {
            self.skip(zeros);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Writes bits from the highest of each byte down.
    #[derive(Default)]
    struct Out(Vec<bool>);

    impl Out {
        fn put(mut self, count: u32, value: u32) -> Self {
            self.0.extend((0..count).rev().map(|i| value >> i & 1 == 1));
            self
        }

        fn golomb(self, value: u32) -> Self {
            let bits = (value + 1).ilog2();
            self.put(bits, 0).put(bits + 1, value + 1)
        }

        fn bytes(&self, head: &[u8]) -> Vec<u8> {
            let bytes = self.0.chunks(8).map(|c| c.iter().enumerate().map(|(i, b)| u8::from(*b) << (7 - i)).sum());
            head.iter().copied().chain(bytes).chain([0x80]).collect()
        }
    }

    fn avc(side: u32) -> Vec<u8> {
        let sps = Out::default().put(24, 0x42_c0_1e).golomb(0).golomb(0).golomb(2).golomb(1).put(1, 0);
        sps.golomb(side / 16 - 1).golomb(side / 16 - 1).put(1, 1).put(3, 0).bytes(&[0x67])
    }

    fn hevc(side: u32) -> Vec<u8> {
        let sps = Out::default().put(4, 0).put(3, 1).put(1, 1).put(32, 0x0160_0000).put(32, 0x0300_9000).put(32, 0x5d);
        // One lower layer with a level of its own.
        let sps = sps.put(1, 0).put(1, 1).put(14, 0).put(8, 60).golomb(0).golomb(1).golomb(side).golomb(side);
        let body = sps.put(1, 0).bytes(&[]);
        let mut escaped = vec![0x42, 1];
        for byte in body {
            if escaped.ends_with(&[0, 0]) && byte <= 3 {
                escaped.push(3);
            }
            escaped.push(byte);
        }
        escaped
    }

    fn stream(units: &[Vec<u8>]) -> Vec<u8> {
        units.iter().flat_map(|u| [&[0, 0, 0, 1][..], u].concat()).collect()
    }

    fn framed(units: &[Vec<u8>]) -> Vec<u8> {
        units.iter().flat_map(|u| [&(u.len() as u32).to_be_bytes()[..], u].concat()).collect()
    }

    fn of(format: &str, version: i32, layout: &str, private: &[u8], data: &[u8]) -> i64 {
        Reader::new(format, version, layout, private).largest(data)
    }

    const LARGE: i64 = 16128 * 16128;

    #[test]
    fn every_parameter_set_counts_wherever_it_stands() {
        for (format, sps) in [("video/x-h264", avc as fn(u32) -> Vec<u8>), ("video/x-h265", hevc)] {
            let (small, large) = (sps(64), sps(16128));
            assert_eq!(of(format, 0, "byte-stream", &[], &stream(std::slice::from_ref(&small))), 64 * 64);
            for units in [[small.clone(), large.clone()], [large.clone(), small.clone()]] {
                assert_eq!(of(format, 0, "byte-stream", &[], &stream(&units)), LARGE, "{format}");
                assert_eq!(of(format, 0, "avc", &[], &framed(&units)), LARGE, "{format}");
                assert_eq!(of(format, 0, "avc", &[], &stream(&units)), LARGE, "{format}");
                // Both under one length.
                assert_eq!(of(format, 0, "avc", &[], &framed(&[stream(&units)[4..].to_vec()])), LARGE, "{format}");
            }
        }
    }

    #[test]
    fn a_decoder_record_counts_and_gives_the_length_of_the_lengths() {
        let sized = |unit: &[u8]| [&(unit.len() as u16).to_be_bytes()[..], unit].concat();
        let (small, large) = (avc(64), avc(16128));
        let record = |units: &[&[u8]]| {
            let head = [1, 0x42, 0, 0x1e, 0xfd, 0xe0 | units.len() as u8];
            head.into_iter().chain(units.iter().flat_map(|u| sized(u))).chain([1, 0, 2, 0x68, 0xce]).collect::<Vec<_>>()
        };
        assert_eq!(of("video/x-h264", 0, "avc", &record(&[&small]), &[]), 64 * 64);
        assert_eq!(of("video/x-h264", 0, "avc", &record(&[&large, &small]), &[]), LARGE);
        // The same, and lengths of one byte from there on.
        let mut other = record(&[&small]);
        other[4] = 0xfc;
        assert_eq!(of("video/x-h264", 0, "avc", &record(&[&small]), &other), TOO_LARGE);
        // No record at all where the caps promise one.
        let late = [&[9, 0x10][..], &stream(std::slice::from_ref(&large))].concat();
        assert_eq!(of("video/x-h264", 0, "avc", &[0, 0], &late), LARGE);
        let mut long = record(&[&small]);
        long[4] = 0xff;
        let mut reader = Reader::new("video/x-h264", 0, "avc", &long);
        reader.largest(&stream(std::slice::from_ref(&small)));
        assert_eq!(reader.largest(&late), LARGE);
        let two = [&(large.len() as u16).to_be_bytes()[..], &large].concat();
        assert_eq!(of("video/x-h264", 0, "avc", &record(&[&small]), &two), LARGE);
        assert_eq!(of("video/x-h264", 0, "avc", &record(&[&small]), &record(&[&large])), LARGE);

        let large = hevc(16128);
        for kind in [33, 34] {
            let mut record = vec![1; 23];
            (record[21], record[22]) = (3, 1);
            record.extend([kind, 0, 1]);
            record.extend(sized(&large));
            assert_eq!(of("video/x-h265", 0, "hvc1", &record, &[]), LARGE);
            record[0] = 2;
            assert_eq!(of("video/x-h265", 0, "hvc1", &record, &[]), TOO_LARGE);
            assert_eq!(of("video/x-h265", 0, "hvc1", &record[..22], &[]), TOO_LARGE);
            record[0] = 1;
            record.pop();
            assert_eq!(of("video/x-h265", 0, "hvc1", &record, &[]), TOO_LARGE);
        }
    }

    #[test]
    fn a_record_has_nothing_out_of_place() {
        let (small, large) = (avc(64), avc(16128));
        // How many of each, and what stands in the two arrays.
        let of = |sets: u8, units: &[&[u8]], pictures: u8, more: &[&[u8]]| {
            let list = |units: &[&[u8]]| {
                units.iter().flat_map(|u| [&(u.len() as u16).to_be_bytes()[..], u].concat()).collect::<Vec<_>>()
            };
            let record = [&[1, 0x42, 0, 0x1e, 0xff, sets][..], &list(units), &[pictures], &list(more)].concat();
            of("video/x-h264", 0, "avc", &record, &[])
        };
        let picture = [0x68, 0xce, 0x38, 0x80];
        assert_eq!(of(1, &[&small], 1, &[&picture]), 64 * 64);
        assert_eq!(of(1, &[&small], 0, &[]), 64 * 64);
        assert_eq!(of(1, &[&small], 1, &[&large]), TOO_LARGE);
        assert_eq!(of(1, &[&small], 1, &[&[&picture[..], &[0, 0, 1], &large].concat()]), LARGE);
        assert_eq!(of(1, &[&picture], 1, &[&picture]), TOO_LARGE);
        assert_eq!(of(2, &[&small], 0, &[]), TOO_LARGE);
        assert_eq!(of(1, &[&small], 2, &[&picture]), TOO_LARGE);
        assert_eq!(super::tests::of("video/x-h264", 0, "avc", &[1, 0x42, 0, 0x1e], &[]), TOO_LARGE);
    }

    #[test]
    fn a_header_that_cannot_be_read_is_too_large() {
        let bare = |format, unit: &[u8]| of(format, 0, "byte-stream", &[], &stream(&[unit.to_vec()]));
        // An offset of 33 zeros, which libavcodec reads on behind.
        let long = Out::default().put(24, 0x42_c0_1e).golomb(0).golomb(0).golomb(1).put(1, 0);
        let long = long.put(32, 0).put(1, 0).put(1, 1).put(32, 0).put(1, 0).golomb(0).golomb(0).golomb(1).put(1, 0);
        let long = long.golomb(1007).golomb(1007).put(1, 1).put(3, 0).bytes(&[0x67]);
        assert_eq!(bare("video/x-h264", &long), TOO_LARGE);

        let (small, second) = (avc(64), hevc(64));
        assert_eq!(bare("video/x-h264", &[&small[..], &[0xff; 4000]].concat()), 64 * 64);
        assert_eq!(bare("video/x-h264", &[&small[..], &[0xff; 5000]].concat()), TOO_LARGE);
        assert_eq!(bare("video/x-h265", &[&second[..], &[0xff; 5000]].concat()), TOO_LARGE);
        for end in 1..6 {
            assert_eq!(bare("video/x-h264", &small[..end]), TOO_LARGE, "{end}");
            assert_eq!(bare("video/x-h265", &second[..end + 2]), TOO_LARGE, "{end}");
        }
        assert_eq!(bare("video/x-h264", &[&small[..], &[0, 0, 2, 1]].concat()), TOO_LARGE);

        // One of a second view goes by the same numbers.
        let mut large = hevc(16128);
        large[1] = 9;
        assert_eq!(bare("video/x-h265", &large), LARGE);
        large[2] = 0x0f;
        assert_eq!(bare("video/x-h265", &large), TOO_LARGE);
    }

    #[test]
    fn lengths_are_not_taken_for_start_codes() {
        let small = avc(64);
        let record = [&[1, 0x42, 0, 0x1e, 0xff, 0xe1, 0, small.len() as u8][..], &small, &[0]].concat();
        let mut reader = Reader::new("video/x-h264", 0, "avc", &record);
        // Lengths of 0x100 to 0x1ff look like one, with a unit of each kind behind.
        for length in 0x100..0x200 {
            assert_eq!(reader.largest(&framed(&[[&[0x41][..], &vec![0xff; length - 1]].concat()])), 64 * 64);
        }
        // Nor is a unit of one byte.
        assert_eq!(reader.largest(&framed(&[vec![0x0a], vec![0x41; 0x107]])), 64 * 64);
        assert_eq!(reader.largest(&framed(&[vec![0x41; 0x107]])), 64 * 64);
    }

    #[test]
    fn the_older_formats_are_read_too() {
        let mpeg2 = [0, 0, 1, 0xb3, 0xf0, 0x0f, 0, 0x33, 0, 0, 1, 0xb5, 0x14, 0x83, 0x60];
        assert_eq!(of("video/mpeg", 2, "", &[], &mpeg2[..8]), 0xf00 * 0xf00);
        assert_eq!(of("video/mpeg", 2, "", &[], &mpeg2), 0x2f00 * 0x3f00);
        // Two extensions of one sequence add up.
        let twice = [&mpeg2[..], &[0, 0, 1, 0xb5, 0x14, 0x82, 0x80]].concat();
        assert_eq!(of("video/mpeg", 2, "", &[], &twice), 0x3f00 * 0x3f00);
        let studio = [0, 0, 1, 0x20, 0x07, 0, 0, 0, 0];
        assert_eq!(of("video/x-xvid", 0, "", &[], &studio), TOO_LARGE);
        let vol = Out::default().put(9, 1).put(1, 0).put(4, 1).put(1, 0).put(2, 0).put(1, 1).put(16, 25).put(1, 1);
        let vol = vol.put(1, 0).put(1, 1).put(13, 8000).put(1, 1).put(13, 8176).put(1, 1).bytes(&[0, 0, 1, 0x20]);
        assert_eq!(of("video/x-xvid", 0, "", &[], &vol), 8000 * 8176);
        assert_eq!(of("video/mpeg", 4, "", &vol, &[]), 8000 * 8176);
        let jpeg = |marker: u8, side: u16| {
            let [a, b] = side.to_be_bytes();
            [&[0xff, marker, 0, 17, 8, a, b, a, b, 3][..], &[0; 9]].concat()
        };
        for marker in [0xc2, 0xf7] {
            let film = [jpeg(0xc0, 64), jpeg(marker, 20_000), jpeg(0xc0, 64)].concat();
            assert_eq!(of("image/jpeg", 0, "", &[], &film), 20_000 * 20_000);
        }
        let vp8 = [0x10, 0, 0, 0x9d, 1, 0x2a, 0xff, 0x3f, 0xff, 0x3f];
        assert_eq!(of("video/x-vp8", 0, "", &[], &vp8), 16383 * 16383);
    }

    #[test]
    fn vp9_and_av1_say_a_new_size_in_a_frame() {
        let key = Out::default().put(8, 0b1000_0010).put(24, 0x49_83_42).put(4, 0b0010).put(16, 63).put(16, 63);
        let key = key.bytes(&[]);
        // Shown, resilient, of no earlier frame's size.
        let inter = Out::default().put(8, 0b1000_0111).put(20, 0).put(3, 0).put(16, 16127).put(16, 16127).bytes(&[]);
        assert_eq!(of("video/x-vp9", 0, "", &[], &key), 64 * 64);
        assert_eq!(of("video/x-vp9", 0, "", &[], &inter), LARGE);
        let index = [0xc1, key.len() as u8, inter.len() as u8, 0xc1];
        assert_eq!(of("video/x-vp9", 0, "", &[], &[&key[..], &inter, &index].concat()), LARGE);
        assert_eq!(of("video/x-vp9", 0, "", &[], &key[..6]), TOO_LARGE);
        let reader = Reader::new("video/x-vp9", 0, "", &[]);
        let glued = [&key[..], &inter].concat();
        let whole = [&glued[..], &reader.index(&glued).unwrap()].concat();
        assert_eq!(indexed(&whole).unwrap(), [&glued[..]]);
        assert!(reader.index(&whole).is_none() && Reader::new("video/x-vp8", 0, "", &[]).index(&glued).is_none());

        let sequence = |bits: u32, side: u32| {
            let head = Out::default().put(5, 0).put(1, 0).put(1, 0).put(5, 0).put(12, 0).put(5, 0);
            let head = head.put(4, bits - 1).put(4, bits - 1).put(bits, side - 1).put(bits, side - 1).put(1, 0);
            // Neither tools nor order hints, and screen content off.
            let body = head.put(3, 0).put(4, 0).put(1, 0).put(1, 0).put(1, 0).put(8, 0).bytes(&[]);
            [&[0x0a, body.len() as u8][..], &body].concat()
        };
        let cut = [&[0x0a, 3][..], &sequence(16, 16128)[2..5]].concat();
        assert_eq!(of("video/x-av1", 0, "obu-stream", &[], &cut), TOO_LARGE);
        let frame = |own: u32| [0x32, 3, 0b0001_0000 | (own as u8) << 2, 0, 0];
        assert_eq!(of("video/x-av1", 0, "obu-stream", &[], &sequence(16, 16128)), LARGE);
        assert_eq!(of("video/x-av1", 0, "obu-stream", &[], &[&sequence(16, 64)[..], &frame(0)].concat()), 64 * 64);
        assert_eq!(of("video/x-av1", 0, "obu-stream", &[], &[&sequence(16, 64)[..], &frame(1)].concat()), 1 << 32);
        assert_eq!(
            of("video/x-av1", 0, "obu-stream", &[&[0x81, 0, 0, 0][..], &sequence(16, 16128)].concat(), &[]),
            LARGE
        );
    }

    #[test]
    fn no_bytes_are_too_odd_to_read() {
        let mut seed = 7u32;
        for round in 0..4000 {
            let noise = (0..round % 90).map(|_| {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                if seed >> 30 == 0 { 0 } else { (seed >> 16) as u8 }
            });
            let noise = [&[[0, 0, 1], [1, 0, 0], [0x67, 0, 0]][round % 3][..], &noise.collect::<Vec<_>>()].concat();
            for format in ["x-h264", "x-h265", "mpeg", "x-xvid", "x-vp8", "x-vp9", "x-av1"] {
                for layout in ["byte-stream", ""] {
                    of(&format!("video/{format}"), 2, layout, &noise, &noise);
                }
            }
            of("image/jpeg", 0, "", &noise, &noise);
        }
    }
}
