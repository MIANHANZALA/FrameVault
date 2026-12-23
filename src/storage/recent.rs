use crate::error::{FrameVaultError, Result};
use serde::{Deserialize, Serialize};
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};
use windows::core::{HSTRING, PCWSTR};
use windows::Win32::Storage::FileSystem::{
    MoveFileExW, MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH,
};
use windows::Win32::UI::Shell::{
    SHFileOperationW, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_SILENT, FO_DELETE, SHFILEOPSTRUCTW,
};

static MANIFEST_LOCK: Mutex<()> = Mutex::new(());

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
        let d = now.saturating_sub(self.modified_epoch_sec);
        if d < 60 {
            "Just now".into()
        } else if d < 3600 {
            format!("{}m ago", d / 60)
        } else if d < 86400 {
            format!("{}h ago", d / 3600)
        } else {
            format!("{}d ago", d / 86400)
        }
    }
}
#[derive(Serialize, Deserialize, Default)]
struct Manifest {
    paths: Vec<String>,
}
pub fn manifest_path() -> PathBuf {
    std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
        .join("FrameVault")
        .join("captures.json")
}
pub fn record_owned_capture(path: &Path) -> Result<()> {
    record_owned_capture_in(&manifest_path(), path)
}
fn write_manifest_atomic(manifest: &Path, m: &Manifest) -> Result<()> {
    if let Some(p) = manifest.parent() {
        fs::create_dir_all(p)?;
    }
    let data = serde_json::to_vec_pretty(m)?;
    let tmp = manifest.with_extension(format!(
        "json.{}.{}.tmp",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    let mut f = File::create(&tmp)?;
    if let Err(e) = f.write_all(&data).and_then(|()| f.sync_all()) {
        drop(f);
        let _ = fs::remove_file(&tmp);
        return Err(e.into());
    }
    drop(f);
    let src = HSTRING::from(tmp.as_os_str());
    let dst = HSTRING::from(manifest.as_os_str());
    let res = unsafe {
        MoveFileExW(
            &src,
            &dst,
            MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
        )
    };
    if let Err(e) = res {
        let _ = fs::remove_file(&tmp);
        return Err(std::io::Error::from_raw_os_error(e.code().0).into());
    }
    Ok(())
}
pub fn record_owned_capture_in(manifest: &Path, path: &Path) -> Result<()> {
    let canonical = path.canonicalize()?;
    let _guard = MANIFEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut m = read_manifest(manifest)?;
    let s = canonical.to_string_lossy().to_string();
    if !m.paths.iter().any(|p| same_path(p, &s)) {
        m.paths.push(s);
    }
    write_manifest_atomic(manifest, &m)
}
fn read_manifest(path: &Path) -> Result<Manifest> {
    if !path.exists() {
        return Ok(Manifest::default());
    };
    Ok(serde_json::from_slice(&fs::read(path)?)?)
}
pub fn load_manifest_from(path: &Path) -> Result<Vec<PathBuf>> {
    Ok(read_manifest(path)?
        .paths
        .into_iter()
        .map(PathBuf::from)
        .collect())
}
fn same_path(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b)
}
pub fn scan_recent_captures(
    videos_dir: &Path,
    screenshots_dir: &Path,
    limit: usize,
) -> Vec<RecentCapture> {
    let owned = load_manifest_from(&manifest_path()).unwrap_or_default();
    let mut out = Vec::new();
    collect_dir(videos_dir, &owned, &mut out);
    if screenshots_dir != videos_dir {
        collect_dir(screenshots_dir, &owned, &mut out)
    };
    out.sort_by(|a, b| b.modified_epoch_sec.cmp(&a.modified_epoch_sec));
    out.truncate(limit);
    out
}
fn collect_dir(dir: &Path, owned: &[PathBuf], out: &mut Vec<RecentCapture>) {
    let (Ok(root), Ok(entries)) = (dir.canonicalize(), fs::read_dir(dir)) else {
        return;
    };
    for e in entries.flatten() {
        let p = e.path();
        let Ok(real) = p.canonicalize() else { continue };
        if !real.starts_with(&root)
            || !owned
                .iter()
                .any(|o| o.canonicalize().map(|x| x == real).unwrap_or(false))
        {
            continue;
        };
        let Some(name) = real.file_name().and_then(|x| x.to_str()).map(str::to_owned) else {
            continue;
        };
        let prefix = if name.starts_with("FrameVault_Rec_") {
            Some((CaptureKind::Recording, ["mp4", "mkv"]))
        } else if name.starts_with("FrameVault_Replay_") {
            Some((CaptureKind::Replay, ["mp4", "mkv"]))
        } else if name.starts_with("FrameVault_Shot_") {
            Some((CaptureKind::Screenshot, ["png", "___"]))
        } else {
            None
        };
        let Some((kind, exts)) = prefix else { continue };
        if !real.is_file()
            || !real
                .extension()
                .and_then(|x| x.to_str())
                .map(|x| exts.iter().any(|e| x.eq_ignore_ascii_case(e)))
                .unwrap_or(false)
        {
            continue;
        };
        let Ok(meta) = fs::metadata(&real) else {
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
            path: real,
            kind,
            size_bytes: meta.len(),
            modified_epoch_sec,
        });
    }
}
fn verified_capture(real: &Path, m: &Manifest, allowed_dirs: &[PathBuf]) -> bool {
    m.paths.iter().any(|p| {
        PathBuf::from(p)
            .canonicalize()
            .map(|x| x == real)
            .unwrap_or(false)
    }) && allowed_dirs.iter().any(|d| {
        d.canonicalize()
            .map(|x| real.starts_with(x))
            .unwrap_or(false)
    })
}
pub fn recycle_capture(path: &Path, allowed_dirs: &[PathBuf]) -> Result<()> {
    let real = path.canonicalize()?;
    let manifest = manifest_path();
    {
        let _guard = MANIFEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let m = read_manifest(&manifest)?;
        if !verified_capture(&real, &m, allowed_dirs) {
            return Err(FrameVaultError::InvalidSettings(
                "Capture is not verified as FrameVault-owned.".into(),
            ));
        }
    }
    let mut from: Vec<u16> = real.as_os_str().encode_wide().collect();
    from.push(0);
    from.push(0);
    let mut op = SHFILEOPSTRUCTW {
        hwnd: Default::default(),
        wFunc: FO_DELETE,
        pFrom: PCWSTR(from.as_ptr()),
        pTo: PCWSTR::null(),
        fFlags: (FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_SILENT).0 as u16,
        fAnyOperationsAborted: windows::Win32::Foundation::BOOL(0),
        hNameMappings: std::ptr::null_mut(),
        lpszProgressTitle: PCWSTR::null(),
    };
    let code = unsafe { SHFileOperationW(&mut op) };
    if code != 0 || op.fAnyOperationsAborted.as_bool() {
        return Err(FrameVaultError::InvalidSettings(format!(
            "Recycle operation failed (code {code})."
        )));
    };
    let _guard = MANIFEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut m = read_manifest(&manifest)?;
    m.paths.retain(|p| {
        PathBuf::from(p)
            .canonicalize()
            .map(|x| x != real)
            .unwrap_or(true)
    });
    write_manifest_atomic(&manifest, &m)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    struct Temp(PathBuf);
    impl Temp {
        fn new() -> Self {
            let p = std::env::temp_dir().join(format!(
                "fv_recent_{}_{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir_all(&p).unwrap();
            Self(p)
        }
    }
    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    #[test]
    fn collection_requires_manifest_and_owned_name_prefix() {
        let t = Temp::new();
        let d = t.0.join("captures");
        fs::create_dir(&d).unwrap();
        let good = d.join("FrameVault_Rec_good.mp4");
        let other = d.join("holiday.mp4");
        let wrong = d.join("random.png");
        for p in [&good, &other, &wrong] {
            fs::write(p, b"x").unwrap();
        }
        let manifest = t.0.join("captures.json");
        record_owned_capture_in(&manifest, &good).unwrap();
        record_owned_capture_in(&manifest, &wrong).unwrap();
        let owned = load_manifest_from(&manifest).unwrap();
        let mut found = Vec::new();
        collect_dir(&d, &owned, &mut found);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].path, good.canonicalize().unwrap());
    }
    #[test]
    fn collection_rejects_manifest_path_outside_allowed_directory() {
        let t = Temp::new();
        let d = t.0.join("inside");
        fs::create_dir(&d).unwrap();
        let outside = t.0.join("FrameVault_Rec_escape.mp4");
        fs::write(&outside, b"x").unwrap();
        let owned = vec![outside];
        let mut found = Vec::new();
        collect_dir(&d, &owned, &mut found);
        assert!(found.is_empty());
        let traversed = d.join("..").join("FrameVault_Rec_escape.mp4");
        assert!(!traversed.canonicalize().unwrap().starts_with(&d));
    }
    #[test]
    fn recycle_rejects_traversal_outside_dir_and_nonowned_file_without_touching_it() {
        let t = Temp::new();
        let d = t.0.join("allowed");
        fs::create_dir(&d).unwrap();
        let outsider = t.0.join("FrameVault_Rec_out.mp4");
        fs::write(&outsider, b"still here").unwrap();
        let m = Manifest {
            paths: vec![outsider.to_string_lossy().into_owned()],
        };
        let traversal = d.join("..").join("FrameVault_Rec_out.mp4");
        assert!(!verified_capture(
            &traversal.canonicalize().unwrap(),
            &m,
            &[d.clone()]
        ));
        assert!(!verified_capture(
            &outsider.canonicalize().unwrap(),
            &Manifest::default(),
            &[t.0.clone()]
        ));
        assert!(!verified_capture(
            &outsider.canonicalize().unwrap(),
            &m,
            &[d]
        ));
        assert_eq!(fs::read(outsider).unwrap(), b"still here");
    }

    #[test]
    fn concurrent_manifest_updates_do_not_lose_entries() {
        let t = Temp::new();
        let manifest = t.0.join("captures.json");
        let mut handles = Vec::new();
        for tid in 0..8usize {
            let dir = t.0.clone();
            let mf = manifest.clone();
            handles.push(std::thread::spawn(move || {
                for i in 0..5usize {
                    let f = dir.join(format!("FrameVault_Shot_{tid}_{i}.png"));
                    fs::write(&f, b"png").unwrap();
                    record_owned_capture_in(&mf, &f).unwrap();
                }
            }));
        }
        for h in handles {
            h.join().unwrap();
        }
        let entries = load_manifest_from(&manifest).unwrap();
        assert_eq!(entries.len(), 40);
    }
}
use std::os::windows::ffi::OsStrExt;
pub fn format_bytes(bytes: u64) -> String {
    let b = bytes as f64;
    if b >= 1073741824.0 {
        format!("{:.2} GB", b / 1073741824.0)
    } else if b >= 1048576.0 {
        format!("{:.1} MB", b / 1048576.0)
    } else if b >= 1024.0 {
        format!("{:.0} KB", b / 1024.0)
    } else {
        format!("{bytes} B")
    }
}
