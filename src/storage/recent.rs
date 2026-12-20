use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaptureKind {
    Recording,
    Replay,
    Screenshot,
}

impl CaptureKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Recording => "REC",
            Self::Replay => "REPLAY",
            Self::Screenshot => "PNG",
        }
    }
}

#[derive(Debug, Clone)]
pub struct RecentCapture {
    pub name: String,
    pub path: PathBuf,
    pub kind: CaptureKind,
    pub size_bytes: u64,
    pub modified_epoch_sec: u64,
}

impl RecentCapture {
    pub fn size_display(&self) -> String {
        format_bytes(self.size_bytes)
    }

    pub fn age_display(&self) -> String {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let diff = now.saturating_sub(self.modified_epoch_sec);
        if diff < 60 {
            "Just now".to_string()
        } else if diff < 3600 {
            format!("{}m ago", diff / 60)
        } else if diff < 86400 {
            format!("{}h ago", diff / 3600)
        } else {
            format!("{}d ago", diff / 86400)
        }
    }
}

pub fn scan_recent_captures(
    videos_dir: &Path,
    screenshots_dir: &Path,
    limit: usize,
) -> Vec<RecentCapture> {
    let mut items = Vec::new();
    collect_dir(videos_dir, &mut items);
    if screenshots_dir != videos_dir {
        collect_dir(screenshots_dir, &mut items);
    }
    items.sort_by(|a, b| b.modified_epoch_sec.cmp(&a.modified_epoch_sec));
    items.truncate(limit);
    items
}

fn collect_dir(dir: &Path, out: &mut Vec<RecentCapture>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let Some(ext) = path.extension().and_then(|s| s.to_str()) else {
            continue;
        };
        let ext_lower = ext.to_ascii_lowercase();
        let name = path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or_default()
            .to_string();

        let kind = match ext_lower.as_str() {
            "png" => CaptureKind::Screenshot,
            "mp4" | "mkv" => {
                if name.to_ascii_lowercase().contains("replay") {
                    CaptureKind::Replay
                } else {
                    CaptureKind::Recording
                }
            }
            _ => continue,
        };

        let Ok(meta) = entry.metadata() else {
            continue;
        };
        let modified_epoch_sec = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_secs())
            .unwrap_or(0);

        out.push(RecentCapture {
            name,
            path,
            kind,
            size_bytes: meta.len(),
            modified_epoch_sec,
        });
    }
}

pub fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    let b = bytes as f64;
    if b >= GB {
        format!("{:.2} GB", b / GB)
    } else if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if b >= KB {
        format!("{:.0} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}
