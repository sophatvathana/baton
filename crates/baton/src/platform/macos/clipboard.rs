//! NSPasteboard clipboard. macOS has no change notification, so changeCount is polled.

use super::super::*;
use crate::clip::{self, MIME_FILES, MIME_HTML, MIME_PNG, MIME_TEXT};
use crate::proto::{ClipFormat, FileEntry};
use objc2::rc::{autoreleasepool, Retained};
use objc2::runtime::ProtocolObject;
use objc2_app_kit::{
    NSPasteboard, NSPasteboardItem, NSPasteboardTypeFileURL, NSPasteboardTypeHTML, NSPasteboardTypePNG,
    NSPasteboardTypeString, NSPasteboardTypeTIFF, NSPasteboardWriting,
};
use objc2_foundation::{NSArray, NSData, NSString};
use std::time::Duration;

/// http://nspasteboard.org: password managers mark secrets with these.
const CONCEALED: &[&str] = &["org.nspasteboard.ConcealedType", "org.nspasteboard.TransientType", "com.agilebits.onepassword"];

struct MacClipboard {
    files_dir: PathBuf,
}

pub fn start(opts: ClipboardOptions, tx: mpsc::UnboundedSender<ClipItem>) -> Result<Arc<dyn Clipboard>> {
    let files_dir = opts.files_dir.clone();
    std::thread::Builder::new().name("baton-clip".into()).spawn(move || {
        let mut last = autoreleasepool(|_| NSPasteboard::generalPasteboard().changeCount());
        loop {
            std::thread::sleep(Duration::from_millis(250));
            let item = autoreleasepool(|_| {
                let pb = NSPasteboard::generalPasteboard();
                let count = pb.changeCount();
                if count == last {
                    return None;
                }
                last = count;
                Some(read(&pb, &opts))
            });
            if let Some(item) = item {
                if (!item.is_empty() || item.secret) && tx.send(item).is_err() {
                    return;
                }
            }
        }
    })?;
    Ok(Arc::new(MacClipboard { files_dir }))
}

fn read(pb: &NSPasteboard, opts: &ClipboardOptions) -> ClipItem {
    let types: Vec<String> = pb.types().map(|t| t.iter().map(|s| s.to_string()).collect()).unwrap_or_default();
    let mut item = ClipItem::default();
    if types.iter().any(|t| CONCEALED.contains(&t.as_str())) {
        item.secret = true;
        return item;
    }
    let (t_string, t_html, t_png, t_tiff, t_file) = unsafe {
        (NSPasteboardTypeString, NSPasteboardTypeHTML, NSPasteboardTypePNG, NSPasteboardTypeTIFF, NSPasteboardTypeFileURL)
    };
    let has = |t: &NSString| types.iter().any(|x| *x == t.to_string());

    if has(t_file) && opts.read_files {
        let paths: Vec<PathBuf> = pb
            .pasteboardItems()
            .map(|items| {
                items
                    .iter()
                    .filter_map(|it| it.stringForType(t_file))
                    .flat_map(|s| clip::parse_uri_list(&s.to_string()))
                    .collect()
            })
            .unwrap_or_default();
        if !paths.is_empty() {
            match clip::bundle_files(&paths, opts.max_size) {
                Ok(b) => item.formats.push(ClipFormat { mime: MIME_FILES.into(), data: postcard::to_stdvec(&b).unwrap() }),
                Err(e) => tracing::info!("not syncing files: {e}"),
            }
        }
    }
    if has(t_string) {
        if let Some(s) = pb.stringForType(t_string) {
            let s = s.to_string();
            if s.len() <= opts.max_size {
                item.formats.push(ClipFormat { mime: MIME_TEXT.into(), data: s.into_bytes() });
            }
        }
    }
    if has(t_html) {
        if let Some(d) = pb.dataForType(t_html) {
            if d.len() <= opts.max_size {
                item.formats.push(ClipFormat { mime: MIME_HTML.into(), data: d.to_vec() });
            }
        }
    }
    let png = if has(t_png) {
        pb.dataForType(t_png).map(|d| d.to_vec())
    } else if has(t_tiff) {
        pb.dataForType(t_tiff).and_then(|d| clip::to_png(&d.to_vec()).ok())
    } else {
        None
    };
    if let Some(p) = png.filter(|p| p.len() <= opts.max_size) {
        item.formats.push(ClipFormat { mime: MIME_PNG.into(), data: p });
    }
    item
}

impl Clipboard for MacClipboard {
    fn set(&self, item: ClipItem) -> Result<()> {
        let files: Option<Vec<PathBuf>> = match item.get(MIME_FILES) {
            Some(d) => {
                let entries: Vec<FileEntry> = postcard::from_bytes(d)?;
                let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?.as_millis();
                Some(clip::unbundle_files(&entries, &self.files_dir.join(stamp.to_string()))?)
            }
            None => None,
        };
        autoreleasepool(|_| {
            let pb = NSPasteboard::generalPasteboard();
            pb.clearContents();
            let (t_string, t_html, t_png, t_file) =
                unsafe { (NSPasteboardTypeString, NSPasteboardTypeHTML, NSPasteboardTypePNG, NSPasteboardTypeFileURL) };
            if let Some(paths) = &files {
                let items: Vec<Retained<ProtocolObject<dyn NSPasteboardWriting>>> = paths
                    .iter()
                    .map(|p| {
                        let it = NSPasteboardItem::new();
                        it.setString_forType(&NSString::from_str(&clip::file_uri(p)), t_file);
                        ProtocolObject::from_retained(it)
                    })
                    .collect();
                pb.writeObjects(&NSArray::from_retained_slice(&items));
            }
            if let Some(t) = item.text_str() {
                pb.setString_forType(&NSString::from_str(t), t_string);
            }
            if let Some(h) = item.get(MIME_HTML) {
                pb.setData_forType(Some(&NSData::with_bytes(h)), t_html);
            }
            if let Some(p) = item.get(MIME_PNG) {
                pb.setData_forType(Some(&NSData::with_bytes(p)), t_png);
            }
        });
        Ok(())
    }
}
