//! What stands between a video or sound file from a stranger and the platform's player. A player
//! goes by what a file holds: a playlist called `clip.mp4` would have it fetch what the list
//! names. So only a file that starts like a recording is handed over ([`check`]), and the parts
//! of the player that reach for the network are cut off as well: `Guard` on Linux, which leaves
//! the decoders of common film and sound alone, and `options_for_file` on macOS. Media Foundation follows no reference out of a container.
//!
//! A URL is the app's own choice and plays as it always does, streams included.

use std::io::Read;
use std::path::{Path, PathBuf};

#[cfg(target_os = "macos")]
mod asset;
#[cfg(target_os = "linux")]
mod caf;
#[cfg(target_os = "linux")]
mod cut;
#[cfg(target_os = "linux")]
mod gst;
#[cfg(target_os = "linux")]
mod guard;
#[cfg(target_os = "linux")]
mod sizes;
#[cfg(target_os = "linux")]
mod source;
#[cfg(target_os = "linux")]
mod still;

#[cfg(target_os = "macos")]
pub use asset::options_for_file;
#[cfg(target_os = "linux")]
pub use cut::{Cut, cut_at};
#[cfg(target_os = "linux")]
pub use guard::Guard;
#[cfg(target_os = "linux")]
pub use still::{NoStill, Still, Stills};

/// Bytes [`is_media`] wants to see of a file.
pub const HEAD: usize = 8192;

/// Whether a file that starts with `head` is a recording in a container or a stream of its own,
/// by its signature. A playlist is not.
pub fn is_media(head: &[u8]) -> bool {
    const FIRST: &[&[u8]] = &[
        b"\x1a\x45\xdf\xa3", // Matroska and WebM
        b"RIFF",
        b"RF64",
        b"OggS",
        b"fLaC",
        b"ID3",
        b"FLV\x01",
        b"\x30\x26\xb2\x75\x8e\x66\xcf\x11", // ASF: WMV and WMA
        b"\0\0\x01",                         // an MPEG program or elementary stream
        b"\0\0\0\x01",
        b"#!AMR",
        b"#!SILK",
        b"caff",
        b".snd",
        b"wvpk",
        b"MAC ",
        b"TTA1",
        b"MPCK",
        b"MP+",
        b"DSD ",
        b"FRM8",
        b".RMF",
        b".ra\xfd",
        b"\x06\x0e\x2b\x34", // MXF
        b"YUV4MPEG2 ",
        b"DKIF",
        b"\x0b\x77",         // AC-3
        b"\x7f\xfe\x80\x01", // DTS
        b"ADIF",
    ];
    const ATOMS: &[&[u8]] = &[b"ftyp", b"moov", b"mdat", b"free", b"wide", b"skip", b"pnot"];
    let at = |from: usize, what: &[u8]| head.get(from..from + what.len()) == Some(what);
    // A transport stream's packets are 188 bytes, 192 with the time a camera puts in front.
    let packets = |first: usize, step: usize| (0..3).all(|i| head.get(first + i * step) == Some(&0x47));
    FIRST.iter().any(|mark| head.starts_with(mark))
        || ATOMS.iter().any(|atom| at(4, atom))
        || head.starts_with(b"FORM") && (at(8, b"AIFF") || at(8, b"AIFC"))
        || packets(0, 188)
        || packets(4, 192)
        || frames(head)
}

/// Whether `head` has two frames of MPEG audio, MP3 or AAC, one right behind the other.
fn frames(head: &[u8]) -> bool {
    // A cut from a longer recording may start in the middle of a frame.
    (0..head.len().min(4096)).any(|at| length(&head[at..]).is_some_and(|n| length(&head[at + n..]).is_some()))
}

/// The length of the MPEG audio frame that `bytes` start with, no longer than they are.
fn length(bytes: &[u8]) -> Option<usize> {
    const MPEG1: [[u32; 14]; 3] = [
        [32, 64, 96, 128, 160, 192, 224, 256, 288, 320, 352, 384, 416, 448],
        [32, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320, 384],
        [32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320],
    ];
    const MPEG2: [[u32; 14]; 2] = [
        [32, 48, 56, 64, 80, 96, 112, 128, 144, 160, 176, 192, 224, 256],
        [8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160],
    ];
    let &[0xff, b, c, d, e, f, ..] = bytes else { return None };
    let n = if b & 0xf6 == 0xf0 {
        // AAC in ADTS.
        usize::from(d & 3) << 11 | usize::from(e) << 3 | usize::from(f >> 5)
    } else if b & 0xe0 == 0xe0 {
        let (version, layer) = (b >> 3 & 3, usize::from(4 - (b >> 1 & 3)));
        let (rate, bits) = (usize::from(c >> 2 & 3), usize::from(c >> 4));
        if version == 1 || layer == 4 || rate == 3 || !(1..15).contains(&bits) {
            return None;
        }
        let first = version == 3;
        let kilobits = if first { MPEG1[layer - 1][bits - 1] } else { MPEG2[layer.min(2) - 1][bits - 1] };
        let hertz = [44_100, 48_000, 32_000][rate] >> (3 - version).min(2);
        let padding = u32::from(c >> 1 & 1);
        match layer {
            1 => (12_000 * kilobits / hertz + padding) as usize * 4,
            3 if !first => (72_000 * kilobits / hertz + padding) as usize,
            _ => (144_000 * kilobits / hertz + padding) as usize,
        }
    } else {
        return None;
    };
    (n > 7 && n < bytes.len()).then_some(n)
}

/// The file `source` names, a path or a `file:` URL. `None` for any other URL.
pub fn local(source: &str) -> Option<PathBuf> {
    let Some(rest) = source.strip_prefix("file:") else {
        return (!source.contains("://")).then(|| PathBuf::from(source));
    };
    let path = rest.strip_prefix("//").map_or(rest, |r| r.strip_prefix("localhost").unwrap_or(r));
    let bytes = path.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        let code = bytes.get(at + 1..at + 3).and_then(|h| u8::from_str_radix(std::str::from_utf8(h).ok()?, 16).ok());
        match code.filter(|_| bytes[at] == b'%') {
            Some(byte) => {
                out.push(byte);
                at += 3;
            }
            None => {
                out.push(bytes[at]);
                at += 1;
            }
        }
    }
    let path = String::from_utf8_lossy(&out).into_owned();
    Some(PathBuf::from(if cfg!(windows) { path.trim_start_matches('/') } else { &path }))
}

/// Refuses a local file that is not a recording. Any URL but a `file:` one passes.
pub fn check(source: &str) -> Result<(), String> {
    local(source).map_or(Ok(()), |path| check_file(&path))
}

pub fn check_file(path: &Path) -> Result<(), String> {
    let failed = |e: std::io::Error| format!("{}: {e}", path.display());
    let mut head = Vec::new();
    std::fs::File::open(path).map_err(failed)?.take(HEAD as u64).read_to_end(&mut head).map_err(failed)?;
    if is_media(&head) { Ok(()) } else { Err(format!("{} is no video or sound", path.display())) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_recording_is_known_by_its_first_bytes_and_a_playlist_is_none() {
        assert!(is_media(b"\0\0\0\x20ftypisom\0\0\x02\0"));
        assert!(is_media(b"RIFF\x24\0\0\0WAVEfmt "));
        assert!(is_media(b"FORM\0\0\0\0AIFFCOMM"));
        let mut ts = vec![0xff; 600];
        for at in [0, 188, 376] {
            ts[at] = 0x47;
        }
        assert!(is_media(&ts));
        for text in [
            "#EXTM3U\n#EXTINF:1,\nhttp://127.0.0.1/a.ts\n",
            "<?xml version=\"1.0\"?><MPD xmlns=\"urn:mpeg:dash:schema:mpd:2011\"/>",
            "v=0\no=- 0 0 IN IP4 127.0.0.1\n",
            "<asx version=\"3.0\"><entry><ref href=\"http://127.0.0.1/\"/></entry></asx>",
            "[playlist]\nFile1=http://127.0.0.1/\n",
            "",
        ] {
            assert!(!is_media(text.as_bytes()), "{text}");
        }
    }

    #[test]
    fn mpeg_audio_is_known_by_two_frames_in_a_row() {
        // 128 kbit/s at 44.1 kHz: 417 bytes.
        let mut mp3 = vec![0u8; 900];
        for at in [10, 427] {
            mp3[at..at + 4].copy_from_slice(&[0xff, 0xfb, 0x90, 0x00]);
        }
        assert!(is_media(&mp3));
        mp3[427] = 0;
        assert!(!is_media(&mp3));
        let mut aac = vec![0u8; 220];
        for at in [0, 100] {
            aac[at..at + 6].copy_from_slice(&[0xff, 0xf1, 0x50, 0x80, 100 >> 3, (100 & 7) << 5]);
        }
        assert!(is_media(&aac));
        assert!(!is_media(&[0xff; 600]));
    }

    #[cfg(unix)]
    #[test]
    fn a_file_url_is_a_file_and_the_webs_are_not() {
        assert_eq!(local("/a b.mp4"), Some("/a b.mp4".into()));
        assert_eq!(local("file:///a%20b.mp4"), Some("/a b.mp4".into()));
        assert_eq!(local("https://example.com/a.mp4"), None);
        assert!(check("https://example.com/live.m3u8").is_ok());
        assert!(check("/no/such/file.mp4").is_err());
    }
}
