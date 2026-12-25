use std::path::Path;

use crate::text;

/// What a file is to a preview, which decides how it is shown.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    Image,
    Video,
    Audio,
    Pdf,
    Markdown,
    Text,
    Table,
    Archive,
    Font,
    /// Nothing but its icon and facts to show.
    Other,
}

/// The MIME type of a file: by its name, then by its first bytes.
pub fn mime_of(name: &str, head: &[u8]) -> String {
    let extension = extension(name);
    // `mime_guess` takes these for a transport stream and for nothing.
    let known = match extension.as_str() {
        "ts" | "mts" | "cts" => Some("text/typescript"),
        "jxl" => Some("image/jxl"),
        _ => None,
    };
    if let Some(mime) = known {
        return mime.to_owned();
    }
    if let Some(mime) = mime_guess::from_path(Path::new(name)).first() {
        return mime.essence_str().to_owned();
    }
    if let Some(found) = infer::get(head) {
        return found.mime_type().to_owned();
    }
    if text::decode(head, true).is_some() { "text/plain" } else { "application/octet-stream" }.to_owned()
}

fn extension(name: &str) -> String {
    Path::new(name).extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default()
}

const RAW: &[&str] = &[
    "3fr", "arw", "cr2", "cr3", "dcr", "dng", "erf", "iiq", "kdc", "mef", "mos", "mrw", "nef", "nrw", "orf", "pef",
    "raf", "raw", "rw2", "rwl", "sr2", "srf", "srw", "x3f",
];
const ARCHIVES: &[&str] = &[
    "7z", "apk", "bz2", "cab", "cbz", "crate", "deb", "epub", "gz", "ipa", "jar", "rar", "rpm", "tar", "tbz", "tbz2",
    "tgz", "txz", "tzst", "whl", "xz", "zip", "zst",
];

/// How to show a file of this name and MIME type. An empty `mime` leaves it to the name and the
/// first bytes, `head`. A video or a sound has to start like one ([`nd_media::is_media`]), or a
/// playlist by such a name would have the player fetch what it lists; without a `head` the name
/// and type are taken at their word, for an icon.
pub fn kind_of(name: &str, mime: &str, head: &[u8]) -> Kind {
    match claimed(name, mime, head) {
        Kind::Video | Kind::Audio if !head.is_empty() && !nd_media::is_media(head) => {
            if text::decode(head, true).is_some() { Kind::Text } else { Kind::Other }
        }
        kind => kind,
    }
}

fn claimed(name: &str, mime: &str, head: &[u8]) -> Kind {
    let by_name = extension(name);
    let extension = by_name.as_str();
    match extension {
        "md" | "markdown" | "mdown" | "mkd" => return Kind::Markdown,
        "csv" | "tsv" => return Kind::Table,
        "ttf" | "otf" | "ttc" | "otc" => return Kind::Font,
        // Lossy guesses: a playlist is text, an SVG a picture, whatever their types say.
        "m3u" | "m3u8" | "pls" | "ts" | "mts" | "cts" => return Kind::Text,
        "svg" => return Kind::Image,
        e if RAW.contains(&e) => return Kind::Image,
        e if ARCHIVES.contains(&e) => return Kind::Archive,
        _ => {}
    }
    let guessed;
    let mime = match mime {
        "" | "application/octet-stream" => {
            guessed = mime_of(name, head);
            &guessed
        }
        given => given,
    };
    let (family, rest) = mime.split_once('/').unwrap_or((mime, ""));
    match (family, rest) {
        ("image", _) => Kind::Image,
        ("video", _) => Kind::Video,
        ("audio", _) => Kind::Audio,
        ("application", "pdf") => Kind::Pdf,
        ("text", "markdown") => Kind::Markdown,
        ("text", "csv" | "tab-separated-values") => Kind::Table,
        ("text", _) => Kind::Text,
        ("font", "ttf" | "otf" | "sfnt" | "collection") => Kind::Font,
        ("application", "ogg") => Kind::Audio,
        ("application", "zip" | "gzip" | "x-tar" | "x-7z-compressed" | "vnd.rar" | "epub+zip" | "java-archive") => {
            Kind::Archive
        }
        // Everything else that reads as text is text: JSON, TOML, a script, a dotfile.
        _ if !head.is_empty() && text::decode(head, true).is_some() => Kind::Text,
        _ => Kind::Other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_name_the_type_and_the_bytes_say_what_a_file_is() {
        let of = |name| kind_of(name, "", b"x");
        assert_eq!(of("IMG_1.HEIC"), Kind::Image);
        assert_eq!(of("a.nef"), Kind::Image);
        assert_eq!(of("a.jxl"), Kind::Image);
        assert_eq!(kind_of("clip.MOV", "", b""), Kind::Video);
        assert_eq!(kind_of("clip.MOV", "", b"\0\0\0\x14ftypqt  "), Kind::Video);
        assert_eq!(kind_of("song.flac", "", b"fLaC\0"), Kind::Audio);
        assert_eq!(of("main.ts"), Kind::Text);
        assert_eq!(of("Makefile"), Kind::Text);
        assert_eq!(of("data.json"), Kind::Text);
        assert_eq!(of("SKILL.md"), Kind::Markdown);
        assert_eq!(of("a.tar.zst"), Kind::Archive);
        assert_eq!(of("Inter.ttf"), Kind::Font);
        assert_eq!(kind_of("", "video/quicktime", b""), Kind::Video);
        assert_eq!(kind_of("noext", "", b"\x89PNG\r\n\x1a\n\0\0\0\0"), Kind::Image);
        assert_eq!(kind_of("noext", "", b"\0\x01\x02\xff\xfe"), Kind::Other);
        assert_eq!(kind_of("a.html", "", b"<p>"), Kind::Text);
    }

    #[test]
    fn a_playlist_is_text_whatever_it_is_called() {
        let list = b"#EXTM3U\n#EXTINF:1,\nhttp://127.0.0.1/a.ts\n";
        assert_eq!(kind_of("clip.mp4", "", list), Kind::Text);
        assert_eq!(kind_of("clip.mp4", "video/mp4", list), Kind::Text);
        assert_eq!(kind_of("clip", "audio/mpeg", list), Kind::Text);
        assert_eq!(kind_of("clip.mp4", "video/mp4", b"\0\x01\x02\x03junk\xff"), Kind::Other);
    }
}
