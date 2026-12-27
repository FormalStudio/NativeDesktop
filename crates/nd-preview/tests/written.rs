//! A file that is another one each time it is read, up to the last try. The helper is started through a
//! script that does the writing, which only a process of its own can be told to.
#![cfg(target_os = "linux")]

use std::io::Read as _;
use std::os::unix::fs::PermissionsExt as _;

use nd_preview::{Cancel, Content, Data, FileStamp, FileState, Trouble};

const PDF: &str = "%PDF-1.4
1 0 obj
<< /Type /Catalog /Pages 2 0 R >>
endobj
2 0 obj
<< /Type /Pages /Kids [3 0 R] /Count 1 >>
endobj
3 0 obj
<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] >>
endobj
trailer << /Size 4 /Root 1 0 R >>
";

/// An archive with nothing in it. What is appended to it makes it another state, and no other kind.
const ARCHIVE: &[u8] = b"PK\x05\x06\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0";

/// Each time that the helper reads the archive it is written, the second time with the PDF. That is written
/// or replaced as it is read, which is the third.
#[test]
fn the_last_try_is_shown_as_it_was_opened_and_told_of_as_changing() {
    let length = PDF.len() as u64;
    let root = tempfile::tempdir().unwrap();
    // A process has one helper program, so each round has its folder and the script looks which it is.
    let script = root.path().join("helper");
    let lines = format!(
        "#!/bin/sh\ncd \"{0}/$(cat '{0}/round')\"\necho $2 >> log\ncase $2 in\n\
         archive) printf a >> live; if [ -e once ]; then /bin/mv next live; else : > once; fi;;\n\
         pdf) case $PWD in *append*) printf more >> live;; *) echo words > text; /bin/mv text live;; esac;;\n\
         esac\nexec '{1}' \"$@\"\n",
        root.path().display(),
        env!("CARGO_BIN_EXE_nd-preview-helper")
    );
    std::fs::write(&script, lines).unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    nd_helper::set_program(script);
    for (last, most) in [("append", length), ("swap", length), ("append", length - 1)] {
        let round = format!("{last}-{most}");
        let dir = root.path().join(&round);
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(root.path().join("round"), round).unwrap();
        let live = dir.join("live");
        std::fs::write(&live, "first").unwrap();
        let state = FileState { most, ..FileState::now(&live) };
        std::fs::write(&live, ARCHIVE).unwrap();
        std::fs::write(dir.join("next"), PDF).unwrap();

        let found = nd_preview::read(&Data::File { path: live.clone(), state }, "live", "", &Cancel::default());
        let asked = std::fs::read_to_string(dir.join("log")).unwrap();
        if most < length {
            assert_eq!(asked, "archive\narchive\n");
            assert!(matches!(found.content, Err(Trouble::Changed)), "{found:?}");
            continue;
        }
        assert_eq!(asked, "archive\narchive\npdf\n");
        assert!(matches!(&found.content, Ok(Content::Pdf(pages)) if pages.len() == 1), "{found:?}");
        assert!(found.is_changing && FileStamp::at(&live) != found.stamp, "{last}");
        let mut read = String::new();
        found.file.unwrap().reader().read_to_string(&mut read).unwrap();
        assert_eq!(read, PDF, "{last}");
    }
}
