//! Wayland clipboard through wlr/ext data-control (works without a focused window).

use super::super::*;
use crate::clip::{self, MIME_FILES, MIME_HTML, MIME_PNG, MIME_TEXT};
use crate::proto::ClipFormat;
use std::io::Read;
use std::time::Duration;
use wl_clipboard_rs::{copy, paste, watch};

const TEXT_TYPES: &[&str] = &["text/plain;charset=utf-8", "UTF8_STRING", "text/plain", "STRING", "TEXT"];
const SECRET_HINT: &str = "x-kde-passwordManagerHint";

struct WaylandClipboard {
    files_dir: PathBuf,
}

pub fn start(opts: ClipboardOptions, tx: mpsc::UnboundedSender<ClipItem>) -> Result<Arc<dyn Clipboard>> {
    let files_dir = opts.files_dir.clone();
    std::thread::Builder::new().name("baton-clip".into()).spawn(move || {
        let mut first = true;
        loop {
            match watch::Watcher::new(watch::ClipboardType::Regular, paste::Seat::Unspecified) {
                Ok(mut w) => loop {
                    match w.next_event() {
                        Ok(Some(watch::ClipboardEvent::Changed { mime_types, mut offer, .. })) => {
                            // The first event is the selection that existed before we started: don't sync it.
                            if std::mem::take(&mut first) {
                                continue;
                            }
                            let item = read_offer(&mime_types, &mut offer, &opts);
                            if (!item.is_empty() || item.secret)
                                && tx.send(item).is_err() {
                                    return;
                                }
                        }
                        Ok(Some(watch::ClipboardEvent::Cleared { .. })) => first = false,
                        Ok(None) => return,
                        Err(e) => {
                            tracing::warn!("clipboard watcher: {e}");
                            break;
                        }
                    }
                },
                Err(e) => tracing::debug!("clipboard watcher unavailable: {e}"),
            }
            std::thread::sleep(Duration::from_secs(3));
        }
    })?;
    Ok(Arc::new(WaylandClipboard { files_dir }))
}

fn read_limited(offer: &mut watch::Offer<'_>, mime: &str, max: usize) -> Option<Vec<u8>> {
    let pipe = offer.receive(mime).ok()?;
    let mut buf = Vec::new();
    pipe.take(max as u64 + 1).read_to_end(&mut buf).ok()?;
    if buf.len() > max {
        tracing::info!("clipboard {mime} larger than limit, skipped");
        return None;
    }
    Some(buf)
}

fn read_offer(types: &[String], offer: &mut watch::Offer<'_>, opts: &ClipboardOptions) -> ClipItem {
    let has = |m: &str| types.iter().any(|t| t == m);
    let mut item = ClipItem::default();
    if has(SECRET_HINT) {
        let hint = read_limited(offer, SECRET_HINT, 64).unwrap_or_default();
        if hint.starts_with(b"secret") {
            item.secret = true;
            return item;
        }
    }
    if let Some(t) = TEXT_TYPES.iter().find(|t| has(t)) {
        if let Some(d) = read_limited(offer, t, opts.max_size) {
            item.formats.push(ClipFormat { mime: MIME_TEXT.into(), data: d });
        }
    }
    if has(MIME_HTML) {
        if let Some(d) = read_limited(offer, MIME_HTML, opts.max_size) {
            item.formats.push(ClipFormat { mime: MIME_HTML.into(), data: d });
        }
    }
    if has(MIME_PNG) {
        if let Some(d) = read_limited(offer, MIME_PNG, opts.max_size) {
            item.formats.push(ClipFormat { mime: MIME_PNG.into(), data: d });
        }
    }
    if opts.read_files && has("text/uri-list") {
        if let Some(d) = read_limited(offer, "text/uri-list", 1 << 20) {
            let paths = clip::parse_uri_list(&String::from_utf8_lossy(&d));
            if !paths.is_empty() && paths.iter().all(|p| p.exists()) {
                match clip::bundle_files(&paths, opts.max_size) {
                    Ok(b) => item.formats.push(ClipFormat { mime: MIME_FILES.into(), data: postcard::to_stdvec(&b).unwrap() }),
                    Err(e) => tracing::info!("not syncing files: {e}"),
                }
            }
        }
    }
    item
}

impl Clipboard for WaylandClipboard {
    fn set(&self, item: ClipItem) -> Result<()> {
        let mut sources = Vec::new();
        let mut add = |mime: &str, data: &[u8]| {
            sources.push(copy::MimeSource {
                source: copy::Source::Bytes(data.to_vec().into_boxed_slice()),
                mime_type: copy::MimeType::Specific(mime.to_string()),
            });
        };
        let mut text = item.get(MIME_TEXT).map(|t| t.to_vec());
        if let Some(files) = item.get(MIME_FILES) {
            let entries: Vec<crate::proto::FileEntry> = postcard::from_bytes(files)?;
            let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?.as_millis();
            let top = clip::unbundle_files(&entries, &self.files_dir.join(stamp.to_string()))?;
            let uris: Vec<String> = top.iter().map(|p| clip::file_uri(p)).collect();
            add("text/uri-list", format!("{}\r\n", uris.join("\r\n")).as_bytes());
            add("x-special/gnome-copied-files", format!("copy\n{}", uris.join("\n")).as_bytes());
            if text.is_none() {
                text = Some(top.iter().map(|p| p.display().to_string()).collect::<Vec<_>>().join("\n").into_bytes());
            }
        }
        if let Some(t) = &text {
            for m in TEXT_TYPES {
                add(m, t);
            }
        }
        if let Some(h) = item.get(MIME_HTML) {
            add(MIME_HTML, h);
        }
        if let Some(p) = item.get(MIME_PNG) {
            add(MIME_PNG, p);
        }
        if sources.is_empty() {
            return Ok(());
        }
        copy::Options::new().copy_multi(sources)?;
        Ok(())
    }
}
