//! Linux: the portal file chooser, zenity alerts (`rfd`), arboard over Wayland data-control or X11, the
//! Secret Service, freedesktop notifications, live activities, `recently-used.xbel`, `xdg-open`
//! and the `FileManager1` interface, StatusNotifierItem (`ksni`), MPRIS (`mpris-server`) and
//! GStreamer.
//! Everything D-Bus runs on zbus's own executor threads, never the app's.

mod activities;
mod audio;
mod dialogs;
pub mod file_preview;
pub(super) mod images;
mod mime;
mod mpris;
mod notifications;
mod tray;

use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::OnceLock;

use super::desktop::{self, ClipboardWorker};
use crate::backend::{AudioControl, Backend, Emitter, Reply};
use crate::{
    Activity, ActivityEnd, ActivityId, ActivityReach, AppIdentity, ClipboardImage, Error, MessageOptions, Notification,
    NotificationId, NowPlaying, OpenOptions, PlayOptions, PlayerId, Result, SaveOptions, Tray, TrayId,
};

pub struct LinuxBackend {
    app: AppIdentity,
    clipboard: ClipboardWorker,
    events: OnceLock<Emitter>,
    trays: tray::Trays,
    mpris: mpris::Mpris,
    activities: activities::Activities,
    audio: audio::Audio,
}

impl LinuxBackend {
    pub fn new(app: &AppIdentity) -> Self {
        Self {
            app: app.clone(),
            clipboard: ClipboardWorker::new(),
            events: OnceLock::new(),
            trays: tray::Trays::default(),
            mpris: mpris::Mpris::new(app),
            activities: activities::Activities::new(app),
            audio: audio::Audio::new(),
        }
    }

    fn emitter(&self) -> Emitter {
        self.events.get().cloned().unwrap_or_else(Emitter::detached)
    }
}

/// Starts `program` detached; its exit status is not waited for.
fn spawn(program: &str, arg: &std::ffi::OsStr) -> Result<()> {
    let mut child = Command::new(program)
        .arg(arg)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| Error::Platform(format!("{program}: {e}")))?;
    std::thread::spawn(move || child.wait());
    Ok(())
}

/// `org.freedesktop.FileManager1.ShowItems`, which Nautilus, Dolphin, Thunar and Nemo serve.
fn show_items(path: &std::path::Path) -> zbus::Result<()> {
    const MANAGER: nd_dbus::Service = nd_dbus::Service {
        name: "org.freedesktop.FileManager1",
        path: "/org/freedesktop/FileManager1",
        interface: "org.freedesktop.FileManager1",
    };
    futures_executor::block_on(async {
        let bus = zbus::Connection::session().await?;
        MANAGER.call(&bus, "ShowItems", &(vec![crate::xbel::file_uri(path)], "")).await?;
        Ok(())
    })
}

fn icon_png(path: &std::path::Path, side: u32) -> Option<Vec<u8>> {
    use resvg::{tiny_skia, usvg};
    let bytes = std::fs::read(path).ok()?;
    let mut output = tiny_skia::Pixmap::new(side, side)?;
    if let Ok(format) = image::guess_format(&bytes) {
        let mut rgba = image::load_from_memory_with_format(&bytes, format).ok()?.into_rgba8();
        for image::Rgba([r, g, b, a]) in rgba.pixels_mut() {
            let color = tiny_skia::ColorU8::from_rgba(*r, *g, *b, *a).premultiply();
            (*r, *g, *b) = (color.red(), color.green(), color.blue());
        }
        let scale = f64::from(side) / f64::from(rgba.width().max(rgba.height()));
        let fit = |n: u32| ((f64::from(n) * scale).round() as u32).max(1);
        let (w, h) = (fit(rgba.width()), fit(rgba.height()));
        let scaled = image::imageops::resize(&rgba, w, h, image::imageops::FilterType::CatmullRom);
        let (left, top) = ((side - w) / 2, (side - h) / 2);
        for (x, y, &image::Rgba([r, g, b, a])) in scaled.enumerate_pixels() {
            let offset = ((top + y) * side + left + x) as usize;
            output.pixels_mut()[offset] = tiny_skia::PremultipliedColorU8::from_rgba(r.min(a), g.min(a), b.min(a), a)?;
        }
    } else {
        let tree = usvg::Tree::from_data(&bytes, &usvg::Options::default()).ok()?;
        let (w, h) = (tree.size().width(), tree.size().height());
        let side = side as f32;
        let scale = side / w.max(h);
        let transform = tiny_skia::Transform::from_scale(scale, scale)
            .post_translate((side - w * scale) / 2., (side - h * scale) / 2.);
        resvg::render(&tree, transform, &mut output.as_mut());
    }
    output.encode_png().ok()
}

impl Backend for LinuxBackend {
    fn attach(&self, events: Emitter) {
        self.audio.set_emitter(events.clone());
        self.mpris.set_emitter(events.clone());
        self.activities.set_emitter(events.clone());
        let _ = self.events.set(events);
    }

    fn open_dialog(&self, options: OpenOptions, reply: Reply<Option<Vec<PathBuf>>>) {
        dialogs::open(options, reply)
    }

    fn save_dialog(&self, options: SaveOptions, reply: Reply<Option<PathBuf>>) {
        dialogs::save(options, reply)
    }

    fn message(&self, options: MessageOptions, reply: Reply<usize>) {
        desktop::dialogs::message(options, reply)
    }

    fn clipboard_read_text(&self, reply: Reply<Option<String>>) {
        self.clipboard.read_text(reply)
    }

    fn clipboard_write_text(&self, text: String, reply: Reply<()>) {
        self.clipboard.write_text(text, reply)
    }

    fn clipboard_read_image(&self, reply: Reply<Option<ClipboardImage>>) {
        self.clipboard.read_image(reply)
    }

    fn clipboard_write_image(&self, image: ClipboardImage, reply: Reply<()>) {
        self.clipboard.write_image(image, reply)
    }

    fn clipboard_read_files(&self, reply: Reply<Option<Vec<PathBuf>>>) {
        self.clipboard.read_files(reply)
    }

    fn clipboard_write_files(&self, files: Vec<PathBuf>, reply: Reply<()>) {
        self.clipboard.write_files(files, reply)
    }

    fn notify(&self, id: NotificationId, notification: Notification, reply: Reply<()>) {
        notifications::show(&self.app, self.emitter(), id, notification, reply)
    }

    fn activity_set(&self, activity: Activity, reply: Reply<()>) {
        self.activities.send(activities::Command::Set(activity, reply))
    }

    fn activity_end(&self, id: ActivityId, end: ActivityEnd, reply: Reply<()>) {
        self.activities.send(activities::Command::End(id, None, end, reply))
    }

    fn activity_reach(&self, reply: Reply<ActivityReach>) {
        self.activities.send(activities::Command::Reach(reply))
    }

    fn recent_add(&self, path: PathBuf, reply: Reply<()>) {
        let app = self.app.clone();
        std::thread::spawn(move || reply.send(crate::xbel::add(&crate::xbel::default_path(), &app, &path)));
    }

    fn recent_clear(&self, reply: Reply<()>) {
        let app = self.app.clone();
        std::thread::spawn(move || reply.send(crate::xbel::clear(&crate::xbel::default_path(), &app)));
    }

    fn credential_set(&self, service: String, account: String, secret: String, reply: Reply<()>) {
        desktop::credential_set(service, account, secret, reply)
    }

    fn credential_get(&self, service: String, account: String, reply: Reply<Option<String>>) {
        desktop::credential_get(service, account, reply)
    }

    fn credential_delete(&self, service: String, account: String, reply: Reply<()>) {
        desktop::credential_delete(service, account, reply)
    }

    fn open_url(&self, url: &str) -> Result<()> {
        spawn("xdg-open", url.as_ref())
    }

    fn open_path(&self, path: PathBuf) -> Result<()> {
        spawn("xdg-open", path.as_os_str())
    }

    fn file_icon(&self, path: PathBuf, side: u32) -> Result<Vec<u8>> {
        nd_icons::load_file_icon(&path, side, 1, |icon| icon_png(&icon, side))
            .map(|(png, _)| png)
            .ok_or_else(|| Error::Invalid(format!("no drawable icon for {}", path.display())))
    }

    fn reveal_path(&self, path: PathBuf) -> Result<()> {
        // Without a file manager serving FileManager1, the folder opens without the selection.
        std::thread::spawn(move || {
            if show_items(&path).is_err() {
                let dir = if path.is_dir() { path.clone() } else { path.parent().map_or(path.clone(), Into::into) };
                let _ = spawn("xdg-open", dir.as_os_str());
            }
        });
        Ok(())
    }

    fn tray_set(&self, tray: Tray, reply: Reply<()>) {
        reply.send(self.trays.set(tray, &self.app.id, self.emitter()))
    }

    fn tray_remove(&self, id: TrayId, reply: Reply<()>) {
        reply.send(self.trays.remove(&id))
    }

    fn media_set(&self, now: Option<NowPlaying>, reply: Reply<()>) {
        self.mpris.set(now, reply)
    }

    fn audio_play(&self, id: PlayerId, options: PlayOptions, reply: Reply<()>) {
        self.audio.play(id, options, reply)
    }

    fn audio_control(&self, id: PlayerId, control: AudioControl, reply: Reply<()>) {
        self.audio.control(id, control, reply)
    }
}

#[cfg(test)]
mod tests {
    use super::icon_png;
    use resvg::tiny_skia::Pixmap;

    #[test]
    fn shrinking_a_large_icon_preserves_a_thin_line_between_samples() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("line.png");
        image::RgbaImage::from_fn(256, 256, |x, _| image::Rgba([if (126..130).contains(&x) { 255 } else { 0 }; 4]))
            .save(&path)
            .unwrap();
        let icon = Pixmap::decode_png(&icon_png(&path, 32).unwrap()).unwrap();
        for x in [15, 16] {
            let alpha = icon.pixel(x, 16).unwrap().alpha();
            assert!((50..=80).contains(&alpha), "expected quarter coverage at {x}, got {alpha}");
        }
    }

    #[test]
    fn resizing_a_white_disc_keeps_translucent_edges_white() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("disc.png");
        image::RgbaImage::from_fn(256, 256, |x, y| {
            let inside = x.abs_diff(128).pow(2) + y.abs_diff(128).pow(2) <= 100 * 100;
            image::Rgba([if inside { 255 } else { 0 }; 4])
        })
        .save(&path)
        .unwrap();
        let icon = image::load_from_memory(&icon_png(&path, 48).unwrap()).unwrap().into_rgba8();
        let mut edges = icon.pixels().filter(|p| (1..255).contains(&p[3])).peekable();
        assert!(edges.peek().is_some());
        assert!(edges.all(|p| p.0[..3] == [255; 3]));
    }

    #[test]
    fn raster_icons_use_the_bytes_and_fit_inside_the_square() {
        use image::ImageFormat::*;
        let dir = tempfile::tempdir().unwrap();
        let source = image::RgbImage::from_pixel(8, 4, image::Rgb([25, 100, 220]));
        for (name, format) in [("art.PNG", Png), ("art.jpg", Jpeg), ("art.webp", WebP), ("art.svg", Jpeg)] {
            let path = dir.path().join(name);
            source.save_with_format(&path, format).unwrap();
            let pixmap = Pixmap::decode_png(&icon_png(&path, 24).unwrap()).unwrap();
            assert_eq!(pixmap.pixel(12, 0).unwrap().alpha(), 0);
            assert!(pixmap.pixel(12, 12).unwrap().blue() > 200);
        }
        let broken = dir.path().join("broken.png");
        std::fs::write(&broken, "broken").unwrap();
        assert!(icon_png(&broken, 24).is_none());
    }

    #[test]
    fn shell_icons_render_vectors_and_preserve_full_color_pngs() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../nd-icons/lucide/icons/search.svg");
        let bytes = icon_png(&path, 48).unwrap();
        let image = Pixmap::decode_png(&bytes).unwrap();
        assert_eq!((image.width(), image.height()), (48, 48));
        assert!(image.pixels().iter().any(|pixel| pixel.alpha() > 0));

        let mut image = Pixmap::new(8, 8).unwrap();
        image.fill(resvg::tiny_skia::Color::from_rgba8(10, 90, 220, 255));
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("folder.png");
        image.save_png(&path).unwrap();
        let scaled = Pixmap::decode_png(&icon_png(&path, 32).unwrap()).unwrap();
        assert_eq!(scaled.pixel(16, 16), image.pixel(4, 4));
    }
}
