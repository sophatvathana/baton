//! Platform-neutral clipboard items, hashing, file bundling and history.

use crate::proto::{ClipFormat, FileEntry};
use anyhow::{bail, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::VecDeque;
use std::path::{Path, PathBuf};

pub const MIME_TEXT: &str = "text/plain;charset=utf-8";
pub const MIME_HTML: &str = "text/html";
pub const MIME_PNG: &str = "image/png";
/// postcard-encoded Vec<FileEntry>
pub const MIME_FILES: &str = "application/x-baton-files";

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ClipItem {
    pub formats: Vec<ClipFormat>,
    /// Marked secret by a password manager: never synced or stored.
    pub secret: bool,
}

impl ClipItem {
    pub fn text(s: &str) -> Self {
        ClipItem { formats: vec![ClipFormat { mime: MIME_TEXT.into(), data: s.as_bytes().to_vec() }], secret: false }
    }

    pub fn get(&self, mime: &str) -> Option<&[u8]> {
        self.formats.iter().find(|f| f.mime == mime).map(|f| f.data.as_slice())
    }

    pub fn text_str(&self) -> Option<&str> {
        self.get(MIME_TEXT).and_then(|d| std::str::from_utf8(d).ok())
    }

    pub fn is_empty(&self) -> bool {
        self.formats.iter().all(|f| f.data.is_empty())
    }

    pub fn size(&self) -> usize {
        self.formats.iter().map(|f| f.data.len()).sum()
    }

    /// Content hash, independent of format order. Used to stop clipboard ping-pong.
    pub fn hash(&self) -> u64 {
        let mut fs: Vec<&ClipFormat> = self.formats.iter().collect();
        fs.sort_by(|a, b| a.mime.cmp(&b.mime));
        let mut h = Sha256::new();
        for f in fs {
            h.update((f.mime.len() as u64).to_le_bytes());
            h.update(f.mime.as_bytes());
            h.update((f.data.len() as u64).to_le_bytes());
            h.update(&f.data);
        }
        u64::from_le_bytes(h.finalize()[..8].try_into().unwrap())
    }

    /// Keep only the formats enabled in config.
    pub fn filtered(mut self, cfg: &crate::config::ClipboardConfig) -> Self {
        self.formats.retain(|f| match f.mime.as_str() {
            MIME_TEXT => cfg.text,
            MIME_HTML => cfg.html,
            MIME_PNG => cfg.images,
            MIME_FILES => cfg.files,
            _ => false,
        });
        self
    }

    pub fn kind(&self) -> &'static str {
        if self.get(MIME_FILES).is_some() {
            "files"
        } else if self.get(MIME_PNG).is_some() && self.get(MIME_TEXT).is_none() {
            "image"
        } else if self.get(MIME_HTML).is_some() {
            "rich text"
        } else {
            "text"
        }
    }

    pub fn preview(&self) -> String {
        if let Some(files) = self.get(MIME_FILES).and_then(|d| postcard::from_bytes::<Vec<FileEntry>>(d).ok()) {
            let top: Vec<&str> = files
                .iter()
                .filter(|f| !f.path.contains('/'))
                .map(|f| f.path.as_str())
                .collect();
            return match top.len() {
                1 => format!("📄 {}", top[0]),
                n => format!("📄 {n} items"),
            };
        }
        if let Some(t) = self.text_str() {
            let one_line: String = t.split_whitespace().collect::<Vec<_>>().join(" ");
            let mut s: String = one_line.chars().take(48).collect();
            if one_line.chars().count() > 48 {
                s.push('…');
            }
            return s;
        }
        if let Some(png) = self.get(MIME_PNG) {
            if let Some((w, h)) = png_size(png) {
                return format!("🖼 image {w}×{h}");
            }
            return "🖼 image".into();
        }
        "(empty)".into()
    }
}

pub fn png_size(png: &[u8]) -> Option<(u32, u32)> {
    if png.len() < 24 || &png[..8] != b"\x89PNG\r\n\x1a\n" {
        return None;
    }
    let w = u32::from_be_bytes(png[16..20].try_into().ok()?);
    let h = u32::from_be_bytes(png[20..24].try_into().ok()?);
    Some((w, h))
}

/// Convert any image the `image` crate understands (TIFF from macOS) to PNG.
pub fn to_png(data: &[u8]) -> Result<Vec<u8>> {
    let img = image::load_from_memory(data)?;
    let mut out = std::io::Cursor::new(Vec::new());
    img.write_to(&mut out, image::ImageFormat::Png)?;
    Ok(out.into_inner())
}

/// Read local files/folders into a bundle, failing if the total exceeds `limit` bytes.
pub fn bundle_files(paths: &[PathBuf], limit: usize) -> Result<Vec<FileEntry>> {
    let mut out = Vec::new();
    let mut total = 0usize;
    fn walk(base: &Path, rel: &str, out: &mut Vec<FileEntry>, total: &mut usize, limit: usize) -> Result<()> {
        let meta = std::fs::symlink_metadata(base)?;
        if meta.is_dir() {
            out.push(FileEntry { path: rel.to_string(), dir: true, data: vec![] });
            let mut entries: Vec<_> = std::fs::read_dir(base)?.collect::<Result<_, _>>()?;
            entries.sort_by_key(|e| e.file_name());
            for e in entries {
                let name = e.file_name().to_string_lossy().to_string();
                walk(&e.path(), &format!("{rel}/{name}"), out, total, limit)?;
            }
        } else if meta.is_file() {
            *total += meta.len() as usize;
            if *total > limit {
                bail!("files exceed the clipboard size limit");
            }
            out.push(FileEntry { path: rel.to_string(), dir: false, data: std::fs::read(base)? });
        }
        Ok(())
    }
    for p in paths {
        let name = p
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| "file".into());
        walk(p, &name, &mut out, &mut total, limit)?;
    }
    Ok(out)
}

/// Write a bundle under `dir` and return the top-level paths (what goes on the clipboard).
pub fn unbundle_files(entries: &[FileEntry], dir: &Path) -> Result<Vec<PathBuf>> {
    std::fs::create_dir_all(dir)?;
    let mut top = Vec::new();
    for e in entries {
        let rel = Path::new(&e.path);
        if rel.is_absolute() || rel.components().any(|c| !matches!(c, std::path::Component::Normal(_))) {
            bail!("refusing unsafe path in file bundle: {}", e.path);
        }
        let dest = dir.join(rel);
        if e.dir {
            std::fs::create_dir_all(&dest)?;
        } else {
            if let Some(p) = dest.parent() {
                std::fs::create_dir_all(p)?;
            }
            std::fs::write(&dest, &e.data)?;
        }
        if !e.path.contains('/') {
            top.push(dest);
        }
    }
    Ok(top)
}

pub fn file_uri(p: &Path) -> String {
    url::Url::from_file_path(p).map(|u| u.to_string()).unwrap_or_else(|_| format!("file://{}", p.display()))
}

pub fn parse_uri_list(text: &str) -> Vec<PathBuf> {
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .filter_map(|l| url::Url::parse(l).ok())
        .filter(|u| u.scheme() == "file")
        .filter_map(|u| u.to_file_path().ok())
        .collect()
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct HistoryEntry {
    pub id: u64,
    pub origin: String,
    pub kind: String,
    pub preview: String,
    pub size: usize,
    /// Unix seconds.
    pub time: u64,
}

#[derive(Debug, Default)]
pub struct History {
    cap: usize,
    items: VecDeque<(HistoryEntry, ClipItem)>,
}

impl History {
    pub fn new(cap: usize) -> Self {
        History { cap, items: VecDeque::new() }
    }

    pub fn set_cap(&mut self, cap: usize) {
        self.cap = cap;
        self.items.truncate(cap);
    }

    pub fn push(&mut self, id: u64, origin: &str, item: &ClipItem) {
        if self.cap == 0 || item.secret || item.is_empty() {
            return;
        }
        let h = item.hash();
        self.items.retain(|(_, it)| it.hash() != h);
        let entry = HistoryEntry {
            id,
            origin: origin.to_string(),
            kind: item.kind().into(),
            preview: item.preview(),
            size: item.size(),
            time: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0),
        };
        self.items.push_front((entry, item.clone()));
        self.items.truncate(self.cap);
    }

    pub fn entries(&self) -> Vec<HistoryEntry> {
        self.items.iter().map(|(e, _)| e.clone()).collect()
    }

    pub fn get(&self, id: u64) -> Option<&ClipItem> {
        self.items.iter().find(|(e, _)| e.id == id).map(|(_, i)| i)
    }

    pub fn clear(&mut self) {
        self.items.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hash_ignores_order() {
        let a = ClipItem {
            formats: vec![
                ClipFormat { mime: MIME_TEXT.into(), data: b"hi".to_vec() },
                ClipFormat { mime: MIME_HTML.into(), data: b"<b>hi</b>".to_vec() },
            ],
            secret: false,
        };
        let mut b = a.clone();
        b.formats.reverse();
        assert_eq!(a.hash(), b.hash());
        assert_ne!(a.hash(), ClipItem::text("hi").hash());
    }

    #[test]
    fn files_round_trip() {
        let src = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(src.path().join("dir/sub")).unwrap();
        std::fs::write(src.path().join("dir/sub/a.txt"), b"A").unwrap();
        std::fs::write(src.path().join("b.bin"), b"BB").unwrap();
        let bundle =
            bundle_files(&[src.path().join("dir"), src.path().join("b.bin")], 1024).unwrap();
        let dst = tempfile::tempdir().unwrap();
        let top = unbundle_files(&bundle, dst.path()).unwrap();
        assert_eq!(top.len(), 2);
        assert_eq!(std::fs::read(dst.path().join("dir/sub/a.txt")).unwrap(), b"A");
        assert!(bundle_files(&[src.path().join("b.bin")], 1).is_err());
    }

    #[test]
    fn rejects_path_traversal() {
        let dst = tempfile::tempdir().unwrap();
        let evil = vec![FileEntry { path: "../x".into(), dir: false, data: vec![] }];
        assert!(unbundle_files(&evil, dst.path()).is_err());
    }

    #[test]
    fn uri_list() {
        let p = parse_uri_list("# comment\r\nfile:///tmp/a%20b.txt\r\nhttps://x\n");
        assert_eq!(p, vec![PathBuf::from("/tmp/a b.txt")]);
    }

    #[test]
    fn history_dedups_and_skips_secrets() {
        let mut h = History::new(2);
        h.push(1, "pc", &ClipItem::text("a"));
        h.push(2, "pc", &ClipItem::text("b"));
        h.push(3, "mac", &ClipItem::text("a"));
        h.push(4, "pc", &ClipItem { secret: true, ..ClipItem::text("pw") });
        let e = h.entries();
        assert_eq!(e.iter().map(|e| e.id).collect::<Vec<_>>(), vec![3, 2]);
    }
}
