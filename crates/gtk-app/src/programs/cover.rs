//! Album covers for the strips of Programs: the picture a media player
//! names in `mpris:artUrl`, only when it is a file on this machine. Nothing
//! is fetched from the network: an http(s) cover is refused like any URI
//! that is not `file://`, and the strip keeps the program's icon.
//!
//! Any program on the session bus can name any path, so a cover is opened
//! only when it is a regular file of at most [`COVER_BYTES_LIMIT`], without
//! blocking on a FIFO put in its place; only a PNG, JPEG, WebP or GIF is
//! decoded, formats gdk-pixbuf hands to glycin's sandbox, its dimensions
//! before its pixels, off the main loop at [`COVER_SIDE`]. Covers are kept by
//! file and modification time while the page shows, and dropped when it hides.

use gtk::gdk_pixbuf::Pixbuf;
use gtk::prelude::*;
use gtk::{gdk, gio, glib};
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::fs::File;
use std::io;
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::SystemTime;

/// The largest cover file opened, in bytes: a cover is a few hundred KiB.
const COVER_BYTES_LIMIT: u64 = 4 * 1024 * 1024;
/// The most pixels a cover may have: gdk-pixbuf holds them all in this
/// process before it scales them down.
const COVER_PIXELS_LIMIT: i64 = 4096 * 4096;
/// The side a cover is decoded to, in device pixels: the 40 px lead of a
/// strip at scale 3.
const COVER_SIDE: i32 = 120;
/// How many covers, and how many refusals logged, are kept while the page
/// shows; past it they start over.
const KEPT_LIMIT: usize = 32;

/// Why a cover is not shown.
#[derive(Debug)]
pub(super) enum Refusal {
    /// Not a `file://` URI of this machine: http, data, a relative path.
    NotLocal,
    Unreadable(io::Error),
    /// A directory, a FIFO, a device.
    NotRegular,
    TooLarge(u64),
    TooManyPixels(i32, i32),
    /// None of the formats glycin decodes.
    Format,
    Undecodable(String),
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Refusal::NotLocal => write!(f, "not a local file"),
            Refusal::Unreadable(error) => write!(f, "unreadable: {error}"),
            Refusal::NotRegular => write!(f, "not a regular file"),
            Refusal::TooLarge(bytes) => {
                write!(f, "{bytes} bytes, over {COVER_BYTES_LIMIT}")
            }
            Refusal::TooManyPixels(width, height) => {
                write!(f, "{width}x{height} pixels, over {COVER_PIXELS_LIMIT}")
            }
            Refusal::Format => write!(f, "not PNG, JPEG, WebP or GIF"),
            Refusal::Undecodable(error) => write!(f, "undecodable: {error}"),
        }
    }
}

/// The path a cover URI names: a `file://` URI of this machine,
/// percent-decoded.
fn local_path(url: &str) -> Result<PathBuf, Refusal> {
    let (path, host) = glib::filename_from_uri(url).map_err(|_| Refusal::NotLocal)?;
    if host.is_some_and(|host| host != "localhost") || !path.is_absolute() {
        return Err(Refusal::NotLocal);
    }
    Ok(path)
}

/// Open the cover at `path` and its modification time, when it is a
/// regular file no larger than [`COVER_BYTES_LIMIT`]. Anything else, a
/// device or a FIFO, is never opened (see
/// [`big_os_kit::file_io::open_regular`]). Blocking I/O.
fn open_cover(path: &Path) -> Result<(File, SystemTime), Refusal> {
    let file = big_os_kit::file_io::open_regular(path).map_err(|error| {
        if error.kind() == io::ErrorKind::InvalidInput {
            Refusal::NotRegular
        } else {
            Refusal::Unreadable(error)
        }
    })?;
    let metadata = file.metadata().map_err(Refusal::Unreadable)?;
    if metadata.len() > COVER_BYTES_LIMIT {
        return Err(Refusal::TooLarge(metadata.len()));
    }
    let modified = metadata.modified().map_err(Refusal::Unreadable)?;
    Ok((file, modified))
}

/// Whether the first bytes of a file are those of a format gdk-pixbuf decodes
/// in glycin's sandbox. Told before gdk-pixbuf picks a loader by its own
/// sniffing, since an in-process loader another package installs (libwmf's)
/// would take the file too.
fn sandboxed_format(head: &[u8; 12]) -> bool {
    head.starts_with(b"\x89PNG\r\n\x1a\n")
        || head.starts_with(&[0xFF, 0xD8, 0xFF])
        || head.starts_with(b"GIF8")
        || (head.starts_with(b"RIFF") && head.ends_with(b"WEBP"))
}

/// Decode the cover `file` opened by [`open_cover`] to fit in [`COVER_SIDE`], its dimensions
/// checked before its pixels are read. Blocking I/O and CPU.
fn decode(file: &File) -> Result<gdk::Texture, Refusal> {
    // gdk-pixbuf reads a sealed copy: the player that named the file may
    // rewrite it between the format check and each of gdk-pixbuf's reads.
    let bytes = big_os_kit::file_io::read_bounded_from(
        file.try_clone().map_err(Refusal::Unreadable)?,
        COVER_BYTES_LIMIT,
    )
    .map_err(|error| Refusal::Undecodable(error.to_string()))?;
    let head = bytes.first_chunk::<12>().ok_or(Refusal::Format)?;
    if !sandboxed_format(head) {
        return Err(Refusal::Format);
    }
    let copy = big_os_kit::memfd::filled("cover", &[&bytes], true).map_err(Refusal::Unreadable)?;
    let path = format!("/proc/self/fd/{}", copy.as_raw_fd());
    let (_, width, height) = Pixbuf::file_info(&path)
        .ok_or_else(|| Refusal::Undecodable("unknown format".to_owned()))?;
    if i64::from(width) * i64::from(height) > COVER_PIXELS_LIMIT {
        return Err(Refusal::TooManyPixels(width, height));
    }
    let pixbuf = Pixbuf::from_file_at_scale(&path, COVER_SIDE, COVER_SIDE, true)
        .map_err(|error| Refusal::Undecodable(error.message().to_owned()))?;
    // gdk-pixbuf holds 8-bit RGB or RGBA, not premultiplied.
    let format = if pixbuf.has_alpha() {
        gdk::MemoryFormat::R8g8b8a8
    } else {
        gdk::MemoryFormat::R8g8b8
    };
    let stride = usize::try_from(pixbuf.rowstride())
        .map_err(|_| Refusal::Undecodable("negative row stride".to_owned()))?;
    Ok(gdk::MemoryTexture::new(
        pixbuf.width(),
        pixbuf.height(),
        format,
        &pixbuf.read_pixel_bytes(),
        stride,
    )
    .upcast())
}

/// The covers of the page while it shows.
#[derive(Default)]
pub(super) struct Covers {
    /// Decoded covers by file and modification time.
    textures: RefCell<HashMap<(PathBuf, SystemTime), gdk::Texture>>,
    /// The cover URIs refused, each logged once.
    refused: RefCell<HashSet<String>>,
    /// Counts the page's hides: a cover read before one is not kept.
    hides: Cell<u64>,
}

impl Covers {
    pub(super) fn new() -> Rc<Self> {
        Rc::default()
    }

    /// The cover `url` names, read and decoded off the main loop; `None`
    /// when it is refused or fails, logged once per URI.
    pub(super) async fn load(self: Rc<Self>, url: String) -> Option<gdk::Texture> {
        let hides = self.hides.get();
        match self.read_cover(&url, hides).await {
            Ok(texture) => Some(texture),
            Err(refusal) => {
                let mut refused = self.refused.borrow_mut();
                if hides == self.hides.get() && !refused.contains(&url) {
                    if refused.len() >= KEPT_LIMIT {
                        refused.clear();
                    }
                    // Debug quotes it: the URI comes from another program.
                    eprintln!("bigsound-app: cover {url:?} not shown: {refusal}");
                    refused.insert(url);
                }
                None
            }
        }
    }

    async fn read_cover(&self, url: &str, hides: u64) -> Result<gdk::Texture, Refusal> {
        let path = local_path(url)?;
        let (path, file, modified) = gio::spawn_blocking(move || {
            open_cover(&path).map(|(file, modified)| (path, file, modified))
        })
        .await
        .map_err(|_| Refusal::Undecodable("the reader stopped".to_owned()))??;
        let key = (path, modified);
        if let Some(texture) = self.textures.borrow().get(&key) {
            return Ok(texture.clone());
        }
        let texture = gio::spawn_blocking(move || decode(&file))
            .await
            .map_err(|_| Refusal::Undecodable("the decoder stopped".to_owned()))??;
        if hides == self.hides.get() {
            let mut textures = self.textures.borrow_mut();
            if textures.len() >= KEPT_LIMIT {
                textures.clear();
            }
            textures.insert(key, texture.clone());
        }
        Ok(texture)
    }

    /// Forget every cover, as the page hides.
    pub(super) fn clear(&self) {
        self.hides.set(self.hides.get() + 1);
        self.textures.borrow_mut().clear();
        self.refused.borrow_mut().clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What `open_cover` makes of `url`, as the name of the refusal.
    fn opened(url: &str) -> &'static str {
        match local_path(url).and_then(|path| open_cover(&path)) {
            Ok(_) => "opened",
            Err(Refusal::NotLocal) => "not local",
            Err(Refusal::Unreadable(error)) if error.kind() == io::ErrorKind::NotFound => "missing",
            Err(Refusal::Unreadable(_)) => "unreadable",
            Err(Refusal::NotRegular) => "not regular",
            Err(Refusal::TooLarge(_)) => "too large",
            Err(Refusal::TooManyPixels(..) | Refusal::Format | Refusal::Undecodable(_)) => {
                "undecodable"
            }
        }
    }

    /// A PNG of `width` by `height` pixels that holds its header alone.
    fn png_header(path: &Path, width: u32, height: u32) {
        let mut ihdr = b"IHDR".to_vec();
        ihdr.extend(width.to_be_bytes());
        ihdr.extend(height.to_be_bytes());
        ihdr.extend([8, 2, 0, 0, 0]);
        let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
        png.extend(13_u32.to_be_bytes());
        png.extend(&ihdr);
        png.extend(big_os_kit::crc32::of(&ihdr).to_be_bytes());
        // An empty stored zlib stream, then the end: no pixel data.
        let idat = b"IDAT\x78\x01\x01\x00\x00\xff\xff\x00\x00\x00\x01";
        for chunk in [&idat[..], b"IEND"] {
            png.extend(
                u32::try_from(chunk.len() - 4)
                    .expect("a short chunk")
                    .to_be_bytes(),
            );
            png.extend(chunk);
            png.extend(big_os_kit::crc32::of(chunk).to_be_bytes());
        }
        std::fs::write(path, png).expect("a header");
    }

    /// The pixel cap is read from the header, before any pixel is decoded.
    #[test]
    fn cover_pixels_capped() {
        let scratch = tempfile::tempdir().expect("a scratch folder");
        let dir = scratch.path();
        let past = dir.join("past.png");
        png_header(&past, 4097, 4096);
        let at_cap = dir.join("cap.png");
        png_header(&at_cap, 4096, 4096);
        let decoded = |path: &Path| decode(&open_cover(path).expect("the header").0);
        let refused = decoded(&past).err().map(|e| e.to_string());
        assert_eq!(refused.as_deref(), Some("4097x4096 pixels, over 16777216"));
        assert!(!matches!(decoded(&at_cap), Err(Refusal::TooManyPixels(..))));
    }

    /// A Windows Metafile, which an in-process loader would decode, and a file
    /// too short to tell, are never handed to gdk-pixbuf.
    #[test]
    fn unsandboxed_formats_refused() {
        let scratch = tempfile::tempdir().expect("a scratch folder");
        let wmf = scratch.path().join("cover.png");
        std::fs::write(&wmf, b"\xd7\xcd\xc6\x9a\0\0\0\0\0\0\0\0\0\0").expect("a file");
        let short = scratch.path().join("short.png");
        std::fs::write(&short, b"\x89PNG").expect("a file");
        for path in [wmf, short] {
            let decoded = decode(&open_cover(&path).expect("a regular file").0);
            assert!(
                matches!(decoded, Err(Refusal::Format)),
                "{}",
                path.display()
            );
        }
        assert!(sandboxed_format(b"RIFF\0\0\0\0WEBP"));
        assert!(!sandboxed_format(b"RIFF\0\0\0\0WAVE"));
    }

    #[test]
    fn covers_refused() {
        let scratch = tempfile::tempdir().expect("a scratch folder");
        let dir = scratch.path();
        let cover = dir.join("capa de teste.png");
        std::fs::write(&cover, b"not decoded here").expect("a small file");
        let oversize = dir.join("big.png");
        let file = File::create(&oversize).expect("a file to grow");
        file.set_len(COVER_BYTES_LIMIT + 1).expect("a sparse file");
        let at_cap = dir.join("cap.png");
        File::create(&at_cap)
            .and_then(|file| file.set_len(COVER_BYTES_LIMIT))
            .expect("a sparse file");
        let fifo = dir.join("fifo.png");
        let made = std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .expect("mkfifo runs");
        assert!(made.success());
        let uri = |path: &Path| {
            glib::filename_to_uri(path, None)
                .expect("an absolute path")
                .to_string()
        };
        for (url, expected) in [
            (uri(&cover), "opened"),
            (uri(&at_cap), "opened"),
            (
                format!("file://localhost{}", cover.display()).replace(' ', "%20"),
                "opened",
            ),
            ("https://example.com/cover.png".to_owned(), "not local"),
            ("http://example.com/cover.png".to_owned(), "not local"),
            ("data:image/png;base64,iVBORw0KGgo=".to_owned(), "not local"),
            ("capa.png".to_owned(), "not local"),
            ("file:capa.png".to_owned(), "not local"),
            ("file://other-host/tmp/capa.png".to_owned(), "not local"),
            (uri(dir), "not regular"),
            (uri(&fifo), "not regular"),
            (uri(&oversize), "too large"),
            (uri(&dir.join("missing.png")), "missing"),
        ] {
            assert_eq!(opened(&url), expected, "{url}");
        }
    }
}
