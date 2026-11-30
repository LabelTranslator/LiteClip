use crate::clip_saver::reserve_name;
use crate::clock;
use crate::config::{Config, replace_file};
use crate::encoders::Encoder;
use crate::ffmpeg::{Ffmpeg, MediaInfo};
use crate::win32;
use anyhow::{Context, Result, anyhow};
use parking_lot::Mutex;
use regex::Regex;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet, VecDeque};
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, SystemTime};
use uuid::Uuid;

const STRIP_FRAMES: usize = 20;
const IMPORTABLE_EXTS: &[&str] = &[
    "mp4", "m4v", "mov", "mkv", "webm", "avi", "wmv", "flv", "ts", "mts", "m2ts",
];

fn default_volume() -> f64 {
    1.0
}

fn default_source() -> String {
    "recorded".to_string()
}

/// Per-track audio mute & volume state (100% JSON compatible with C# `TrackMix`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "PascalCase")]
pub struct TrackMix {
    #[serde(default)]
    pub track: i32,
    #[serde(default)]
    pub muted: bool,
    #[serde(default = "default_volume")]
    pub volume: f64,
}

/// Persisted clip metadata in `<clips_folder>\.liteclip\library.json` (100% compatible with C# `ClipInfo`).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct ClipInfo {
    #[serde(default)]
    pub favorite: bool,
    #[serde(default = "default_source")]
    pub source: String,
    #[serde(default)]
    pub game: Option<String>,
    #[serde(default)]
    pub created: i64,
    #[serde(default)]
    pub link_url: Option<String>,
    #[serde(default)]
    pub link_expires: i64,
    #[serde(default)]
    pub medal_id: Option<String>,
    #[serde(default)]
    pub size: i64,
    #[serde(default)]
    pub mtime: i64,
    #[serde(default)]
    pub duration: f64,
    #[serde(default)]
    pub width: i32,
    #[serde(default)]
    pub height: i32,
    #[serde(default)]
    pub codec: Option<String>,
    #[serde(default)]
    pub thumb: Option<String>,
    #[serde(default)]
    pub audio: i32,
    #[serde(default)]
    pub mix: Option<Vec<TrackMix>>,
    #[serde(default)]
    pub timeline: Option<String>,
}

impl Default for ClipInfo {
    fn default() -> Self {
        Self {
            favorite: false,
            source: "recorded".to_string(),
            game: None,
            created: 0,
            link_url: None,
            link_expires: 0,
            medal_id: None,
            size: 0,
            mtime: 0,
            duration: 0.0,
            width: 0,
            height: 0,
            codec: None,
            thumb: None,
            audio: 0,
            mix: None,
            timeline: None,
        }
    }
}

/// View model for a clip in the library UI.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClipEntry {
    pub id: String,
    pub title: String,
    pub path: PathBuf,
    pub thumb_path: Option<PathBuf>,
    pub created: i64,
    pub size: u64,
    pub duration: f64,
    pub width: i32,
    pub height: i32,
    pub codec: Option<String>,
    pub favorite: bool,
    pub source: String,
    pub game: Option<String>,
    pub link_url: Option<String>,
    pub link_expires: i64,
    pub audio: i32,
    pub mix: Option<Vec<TrackMix>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TimelineTrack {
    pub index: usize,
    pub name: String,
    pub kind: String,
    pub user: Option<String>,
    pub wave: Vec<f32>,
    pub stem_path: Option<PathBuf>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TimelineData {
    pub strip_path: Option<PathBuf>,
    pub frames: usize,
    pub tracks: Vec<TimelineTrack>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CachedTimeline {
    strip: Option<String>,
    frames: usize,
    tracks: Vec<CachedTimelineTrack>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CachedTimelineTrack {
    index: usize,
    name: String,
    kind: String,
    #[serde(default)]
    wave: Vec<f32>,
}

/// Classifies an audio track title into `"mix"`, `"game"`, `"discord"`, `"discord-user"`, `"mic"`, or `"other"`.
/// Recognizes both legacy `"Discord: <Friend>"` and native `"Voice: <Friend>"` tracks!
pub fn track_kind(name: &str, index: usize, count: usize, unnamed: bool) -> &'static str {
    let n = name.trim().to_ascii_lowercase();
    match n.as_str() {
        "game + mic"
        | "all audio"
        | "all"
        | "mix"
        | "game + discord"
        | "game + discord + mic" => "mix",
        "game" => "game",
        "discord" => "discord",
        "mic" => "mic",
        _ if (n.starts_with("discord:") && n.len() > 8)
            || (n.starts_with("voice:") && n.len() > 6) =>
        {
            "discord-user"
        }
        _ if unnamed && count == 3 => match index {
            0 => "mix",
            1 => "game",
            _ => "mic",
        },
        _ => "other",
    }
}

/// Returns `(editable_indices, mix_track_index)`. Hides the combined `"mix"` track when >=2 component tracks exist.
pub fn editable_track_indices(kinds: &[&str]) -> (Vec<usize>, Option<usize>) {
    let mut mix_index: Option<usize> = None;
    let mut non_mix = Vec::new();
    for (i, &k) in kinds.iter().enumerate() {
        if k == "mix" && mix_index.is_none() {
            mix_index = Some(i);
        } else {
            non_mix.push(i);
        }
    }
    if mix_index.is_some() && non_mix.len() >= 2 {
        (non_mix, mix_index)
    } else {
        ((0..kinds.len()).collect(), None)
    }
}

pub fn editable_track_indices_for_media(media: &MediaInfo) -> (Vec<usize>, Option<usize>) {
    let unnamed = media.audio.iter().all(|t| t.is_empty());
    let count = media.audio.len();
    let kinds: Vec<&str> = media
        .audio
        .iter()
        .enumerate()
        .map(|(i, t)| track_kind(t, i, count, unnamed))
        .collect();
    editable_track_indices(&kinds)
}

/// Makes arbitrary text safe as a Windows filename.
pub fn safe_name(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if is_invalid_filename_char(c) {
            out.push(' ');
        } else {
            out.push(c);
        }
    }
    let mut r = out.trim().trim_start_matches('.').trim().to_string();
    if r.chars().count() > 120 {
        r = r.chars().take(120).collect::<String>().trim().to_string();
    }
    if r.is_empty() {
        "Video".to_string()
    } else {
        r
    }
}

fn is_invalid_filename_char(c: char) -> bool {
    (c as u32) < 32 || matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*')
}

fn is_reserved_win_name(title: &str) -> bool {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| {
        Regex::new(r"(?i)^(CON|PRN|AUX|NUL|COM[1-9]|LPT[1-9])$").unwrap()
    });
    re.is_match(title)
}

fn is_recorded_filename(name: &str) -> bool {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| Regex::new(r"^Clip \d{4}-\d{2}-\d{2} \d{2}-\d{2}-\d{2}").unwrap());
    re.is_match(name)
}

pub(crate) fn short_hash(s: &str) -> String {
    let digest = Sha256::digest(s.as_bytes());
    hex::encode(&digest[..8])
}

fn copy_file_with_progress(src: &Path, dest: &Path, progress: &dyn Fn(f64)) -> Result<()> {
    let meta = fs::metadata(src)?;
    let total = meta.len();
    let mut i = File::open(src)?;
    let mut o = File::create(dest)?;
    let mut buf = vec![0u8; 1 << 20];
    let mut done = 0u64;
    loop {
        let n = i.read(&mut buf)?;
        if n == 0 {
            break;
        }
        o.write_all(&buf[..n])?;
        done += n as u64;
        if total > 0 {
            progress((done as f64) / (total as f64));
        }
    }
    o.flush()?;
    Ok(())
}

/// Computes 300 RMS loudness buckets in `[0.0, 1.0]` (-50 dB .. 0 dB) from mono 16-bit LE PCM bytes.
pub fn compute_waveform_envelope(pcm: &[u8], buckets: usize) -> Vec<f32> {
    let samples = pcm.len() / 2;
    let mut result = Vec::with_capacity(buckets);
    for b in 0..buckets {
        let from = samples * b / buckets;
        let to = samples * (b + 1) / buckets;
        let mut sum = 0.0f64;
        for i in from..to {
            let s = i16::from_le_bytes([pcm[2 * i], pcm[2 * i + 1]]) as f64 / 32768.0;
            sum += s * s;
        }
        let rms = if to > from {
            (sum / (to - from) as f64).sqrt()
        } else {
            0.0
        };
        let db = if rms > 0.0 {
            20.0 * rms.log10()
        } else {
            -100.0
        };
        let norm = ((db + 50.0) / 50.0).clamp(0.0, 1.0);
        result.push((norm * 100.0).round() as f32 / 100.0);
    }
    result
}

struct FileStat {
    name: String,
    path: PathBuf,
    size: u64,
    mtime_ticks: i64,
    mtime_unix_ms: i64,
}

impl FileStat {
    fn from_path(path: PathBuf) -> Option<Self> {
        let meta = fs::metadata(&path).ok()?;
        if !meta.is_file() {
            return None;
        }
        let name = path.file_name()?.to_string_lossy().into_owned();
        let mtime = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
        Some(Self {
            name,
            path,
            size: meta.len(),
            mtime_ticks: clock::system_time_to_dotnet_ticks(mtime),
            mtime_unix_ms: clock::system_time_to_unix_ms(mtime),
        })
    }
}

fn is_hidden_file(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        (meta.file_attributes() & 0x2) != 0 // FILE_ATTRIBUTE_HIDDEN
    }
    #[cfg(not(windows))]
    {
        let _ = meta;
        false
    }
}

struct IndexState {
    folder: PathBuf,
    loaded: bool,
    unreadable: bool,
    entries: HashMap<String, ClipInfo>,
}

impl IndexState {
    fn new() -> Self {
        Self {
            folder: PathBuf::new(),
            loaded: false,
            unreadable: false,
            entries: HashMap::new(),
        }
    }

    fn find_key(&self, name: &str) -> Option<String> {
        if self.entries.contains_key(name) {
            return Some(name.to_string());
        }
        self.entries
            .keys()
            .find(|k| k.eq_ignore_ascii_case(name))
            .cloned()
    }

    fn get_mut_ci(&mut self, name: &str) -> Option<&mut ClipInfo> {
        let key = self.find_key(name)?;
        self.entries.get_mut(&key)
    }

    fn remove_ci(&mut self, name: &str) -> Option<ClipInfo> {
        let key = self.find_key(name)?;
        self.entries.remove(&key)
    }

    fn ensure_loaded(&mut self, folder: &Path) {
        if self.loaded && self.folder == folder && !self.unreadable {
            return;
        }
        let p = folder.join(".liteclip").join("library.json");
        let tmp = PathBuf::from(format!("{}.tmp", p.display()));
        let src = if p.exists() {
            Some(p.clone())
        } else if tmp.exists() {
            Some(tmp)
        } else {
            None
        };

        let mut ok = true;
        let mut loaded_map = HashMap::new();
        if let Some(src_path) = src {
            match fs::read_to_string(&src_path)
                .map_err(anyhow::Error::from)
                .and_then(|txt| {
                    serde_json::from_str::<HashMap<String, ClipInfo>>(&txt)
                        .map_err(anyhow::Error::from)
                }) {
                Ok(map) => loaded_map = map,
                Err(e) => {
                    ok = false;
                    tracing::error!("library index unreadable: {e}");
                    let bad = PathBuf::from(format!("{}.bad", p.display()));
                    let _ = fs::copy(&p, &bad);
                }
            }
        }
        if ok || !self.loaded || self.folder != folder {
            self.entries = loaded_map;
        }
        self.folder = folder.to_path_buf();
        self.loaded = true;
        self.unreadable = !ok;
    }

    fn save(&self) {
        if self.unreadable || self.folder.as_os_str().is_empty() {
            return;
        }
        let dir = self.folder.join(".liteclip");
        if let Err(e) = fs::create_dir_all(&dir) {
            tracing::error!("library dir create failed: {e}");
            return;
        }
        win32::set_hidden_attr(&dir);
        let p = dir.join("library.json");
        let tmp = dir.join("library.json.tmp");
        match serde_json::to_string(&self.entries) {
            Ok(json) => {
                if let Err(e) = fs::write(&tmp, json).and_then(|()| replace_file(&tmp, &p)) {
                    tracing::error!("library save failed: {e}");
                }
            }
            Err(e) => tracing::error!("library serialize failed: {e}"),
        }
    }

    fn info_for(&mut self, stat: &FileStat, dirty: &mut bool) -> ClipInfo {
        if let Some(key) = self.find_key(&stat.name) {
            return self.entries[&key].clone();
        }
        let info = ClipInfo {
            source: if is_recorded_filename(&stat.name) {
                "recorded".into()
            } else {
                "imported".into()
            },
            created: stat.mtime_unix_ms,
            ..Default::default()
        };
        self.entries.insert(stat.name.clone(), info.clone());
        *dirty = true;
        info
    }
}

type ClipUpdatedCb = Arc<dyn Fn(ClipEntry) + Send + Sync>;

struct ThumbWorkerState {
    queue: VecDeque<String>,
    queued: HashSet<String>,
    running: bool,
    cfg: Option<Config>,
}

struct LibraryInner {
    thumb_dir: PathBuf,
    preview_dir: PathBuf,
    index: Mutex<IndexState>,
    ffmpeg_exe: Mutex<Option<PathBuf>>,
    on_clip_updated: Mutex<Option<ClipUpdatedCb>>,
    thumb_worker: Mutex<ThumbWorkerState>,
    timeline_lock: Mutex<()>,
}

/// Manages the clip folder, `<clips_folder>\.liteclip\library.json`, thumbnails, timelines, and storage cap.
#[derive(Clone)]
pub struct Library {
    inner: Arc<LibraryInner>,
}

impl Default for Library {
    fn default() -> Self {
        Self::new()
    }
}

impl Library {
    pub fn new() -> Self {
        let local = Config::local_dir();
        Self::with_dirs(local.join("thumbs"), local.join("preview"))
    }

    /// Creates a `Library` with explicit thumbnail & preview directories (ideal for hermetic tests).
    pub fn with_dirs(thumb_dir: PathBuf, preview_dir: PathBuf) -> Self {
        Self {
            inner: Arc::new(LibraryInner {
                thumb_dir,
                preview_dir,
                index: Mutex::new(IndexState::new()),
                ffmpeg_exe: Mutex::new(None),
                on_clip_updated: Mutex::new(None),
                thumb_worker: Mutex::new(ThumbWorkerState {
                    queue: VecDeque::new(),
                    queued: HashSet::new(),
                    running: false,
                    cfg: None,
                }),
                timeline_lock: Mutex::new(()),
            }),
        }
    }

    pub fn thumb_dir(&self) -> &Path {
        &self.inner.thumb_dir
    }

    pub fn preview_dir(&self) -> &Path {
        &self.inner.preview_dir
    }

    pub fn set_ffmpeg(&self, exe: Option<PathBuf>) {
        *self.inner.ffmpeg_exe.lock() = exe;
    }

    pub fn set_on_clip_updated<F>(&self, cb: F)
    where
        F: Fn(ClipEntry) + Send + Sync + 'static,
    {
        *self.inner.on_clip_updated.lock() = Some(Arc::new(cb));
    }

    pub fn is_video(path: &Path) -> bool {
        path.extension()
            .and_then(|e| e.to_str())
            .is_some_and(|ext| IMPORTABLE_EXTS.iter().any(|x| ext.eq_ignore_ascii_case(x)))
    }

    fn is_fresh(stat: &FileStat, info: &ClipInfo) -> bool {
        info.size == stat.size as i64 && info.mtime == stat.mtime_ticks
    }

    fn to_entry(&self, stat: &FileStat, info: &ClipInfo) -> ClipEntry {
        let fresh = Self::is_fresh(stat, info);
        let thumb_path = if fresh {
            info.thumb.as_ref().map(|t| self.inner.thumb_dir.join(t))
        } else {
            None
        };
        let title = Path::new(&stat.name)
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| stat.name.clone());
        let now_ms = clock::unix_ms_now();
        let (link_url, link_expires) = if let Some(ref url) = info.link_url {
            if info.link_expires == 0 || info.link_expires > now_ms {
                (Some(url.clone()), info.link_expires)
            } else {
                (None, 0)
            }
        } else {
            (None, 0)
        };
        ClipEntry {
            id: stat.name.clone(),
            title,
            path: stat.path.clone(),
            thumb_path,
            created: if info.created > 0 {
                info.created
            } else {
                stat.mtime_unix_ms
            },
            size: stat.size,
            duration: if fresh { info.duration } else { 0.0 },
            width: if fresh { info.width } else { 0 },
            height: if fresh { info.height } else { 0 },
            codec: if fresh { info.codec.clone() } else { None },
            favorite: info.favorite,
            source: info.source.clone(),
            game: info.game.clone(),
            link_url,
            link_expires,
            audio: info.audio,
            mix: info.mix.clone().filter(|m| !m.is_empty()),
        }
    }

    fn scan_files(cfg: &Config) -> Vec<FileStat> {
        let Ok(rd) = fs::read_dir(&cfg.clips_folder) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for entry in rd.flatten() {
            let path = entry.path();
            let Ok(meta) = entry.metadata() else { continue };
            if !meta.is_file() || meta.len() == 0 || is_hidden_file(&meta) {
                continue;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') {
                continue;
            }
            if !path
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("mp4"))
            {
                continue;
            }
            if let Some(stat) = FileStat::from_path(path) {
                out.push(stat);
            }
        }
        out
    }

    pub fn path_of(cfg: &Config, id: &str) -> Result<PathBuf> {
        if id.is_empty() || id.contains(['\\', '/', ':']) {
            return Err(anyhow!("Unknown clip."));
        }
        let p = cfg.clips_folder.join(id);
        if !p.is_file() {
            return Err(anyhow!("That clip doesn't exist anymore."));
        }
        Ok(p)
    }

    fn stat_of(cfg: &Config, id: &str) -> Result<FileStat> {
        let p = Self::path_of(cfg, id)?;
        FileStat::from_path(p).ok_or_else(|| anyhow!("That clip doesn't exist anymore."))
    }

    fn delete_timeline_files(&self, key: Option<&str>) {
        if let Some(k) = key {
            for suffix in ["-strip.jpg", "-timeline.json"] {
                let _ = fs::remove_file(self.inner.thumb_dir.join(format!("{k}{suffix}")));
            }
        }
    }

    fn delete_thumb_files(&self, info: &ClipInfo) {
        if let Some(ref t) = info.thumb {
            let _ = fs::remove_file(self.inner.thumb_dir.join(t));
        }
        self.delete_timeline_files(info.timeline.as_deref());
    }

    /// Scans `cfg.clips_folder`, syncs `library.json`, and queues missing thumbnails in the background.
    pub fn list(&self, cfg: &Config) -> Vec<ClipEntry> {
        if !cfg.clips_folder.is_dir() {
            return Vec::new();
        }
        let files = Self::scan_files(cfg);
        let mut result = Vec::with_capacity(files.len());
        let mut need_thumbs = Vec::new();

        {
            let mut idx = self.inner.index.lock();
            idx.ensure_loaded(&cfg.clips_folder);
            let mut dirty = false;
            let mut seen: HashSet<String> = HashSet::new();

            for stat in &files {
                seen.insert(stat.name.to_ascii_lowercase());
                let mut info = idx.info_for(stat, &mut dirty);
                if let Some(ref thumb) = info.thumb
                    && !self.inner.thumb_dir.join(thumb).is_file()
                {
                    info.thumb = None;
                    if let Some(slot) = idx.get_mut_ci(&stat.name) {
                        slot.thumb = None;
                    }
                }
                if !Self::is_fresh(stat, &info) || info.thumb.is_none() {
                    need_thumbs.push(stat.name.clone());
                }
                result.push(self.to_entry(stat, &info));
            }

            let gone: Vec<String> = idx
                .entries
                .keys()
                .filter(|k| {
                    !seen.contains(&k.to_ascii_lowercase()) && !cfg.clips_folder.join(k).exists()
                })
                .cloned()
                .collect();
            for k in gone {
                if let Some(removed) = idx.entries.remove(&k) {
                    self.delete_thumb_files(&removed);
                    dirty = true;
                }
            }
            if dirty {
                idx.save();
            }
        }

        for name in need_thumbs {
            self.queue_thumb(cfg, &name);
        }
        result
    }

    pub fn get(&self, cfg: &Config, id: &str) -> Result<ClipEntry> {
        let stat = Self::stat_of(cfg, id)?;
        let mut idx = self.inner.index.lock();
        idx.ensure_loaded(&cfg.clips_folder);
        let mut dirty = false;
        let info = idx.info_for(&stat, &mut dirty);
        if dirty {
            idx.save();
        }
        Ok(self.to_entry(&stat, &info))
    }

    pub fn info(&self, cfg: &Config, id: &str) -> Result<ClipInfo> {
        let stat = Self::stat_of(cfg, id)?;
        let mut idx = self.inner.index.lock();
        idx.ensure_loaded(&cfg.clips_folder);
        let mut dirty = false;
        Ok(idx.info_for(&stat, &mut dirty))
    }

    pub fn save(&self, cfg: &Config) {
        let mut idx = self.inner.index.lock();
        idx.ensure_loaded(&cfg.clips_folder);
        idx.save();
    }

    pub fn added(
        &self,
        cfg: &Config,
        path: &Path,
        source: &str,
        game: Option<String>,
        created: i64,
        favorite: bool,
    ) {
        let info = ClipInfo {
            source: source.to_string(),
            game,
            created: if created > 0 {
                created
            } else {
                clock::unix_ms_now()
            },
            favorite,
            ..Default::default()
        };
        self.add(cfg, path, info, true);
    }

    pub fn add(&self, cfg: &Config, path: &Path, info: ClipInfo, save_now: bool) {
        let Some(name) = path.file_name().map(|s| s.to_string_lossy().into_owned()) else {
            return;
        };
        let needs_thumb = info.thumb.is_none();
        {
            let mut idx = self.inner.index.lock();
            idx.ensure_loaded(&cfg.clips_folder);
            idx.entries.insert(name.clone(), info);
            if save_now {
                idx.save();
            }
        }
        if needs_thumb {
            self.queue_thumb(cfg, &name);
        }
    }

    /// Renames a clip file and updates `library.json`, enforcing Windows filename rules.
    pub fn rename(&self, cfg: &Config, id: &str, new_title: &str) -> Result<ClipEntry> {
        let title = new_title.trim().trim_end_matches('.');
        if title.is_empty() {
            return Err(anyhow!("The name can't be empty."));
        }
        if title.chars().any(is_invalid_filename_char) {
            return Err(anyhow!("Names can't contain \\ / : * ? \" < > |"));
        }
        if title.starts_with('.') {
            return Err(anyhow!("Names can't start with a dot."));
        }
        if is_reserved_win_name(title) {
            return Err(anyhow!("Windows doesn't allow a file named \"{title}\"."));
        }
        if title.chars().count() > 150 {
            return Err(anyhow!("That name is too long."));
        }

        let stat = Self::stat_of(cfg, id)?;
        let new_name = format!("{title}.mp4");
        let new_path = cfg.clips_folder.join(&new_name);
        if new_name == stat.name {
            return self.get(cfg, id);
        }
        if !new_name.eq_ignore_ascii_case(&stat.name) && new_path.exists() {
            return Err(anyhow!("There's already a clip called \"{title}\"."));
        }

        {
            let mut idx = self.inner.index.lock();
            idx.ensure_loaded(&cfg.clips_folder);
            for attempt in 0..=15 {
                match fs::rename(&stat.path, &new_path) {
                    Ok(()) => break,
                    Err(e) => {
                        if attempt >= 15 {
                            return Err(anyhow!("Couldn't rename it: {e}"));
                        }
                        std::thread::sleep(Duration::from_millis(100));
                    }
                }
            }
            if let Some(info) = idx.remove_ci(&stat.name) {
                idx.entries.insert(new_name.clone(), info);
            }
            idx.save();
        }
        self.get(cfg, &new_name)
    }

    pub fn set_favorite(&self, cfg: &Config, id: &str, favorite: bool) -> Result<ClipEntry> {
        let stat = Self::stat_of(cfg, id)?;
        let mut idx = self.inner.index.lock();
        idx.ensure_loaded(&cfg.clips_folder);
        let mut dirty = false;
        let _ = idx.info_for(&stat, &mut dirty);
        let info = idx.get_mut_ci(&stat.name).unwrap();
        info.favorite = favorite;
        let cloned = info.clone();
        idx.save();
        Ok(self.to_entry(&stat, &cloned))
    }

    pub fn set_link(&self, cfg: &Config, id: &str, url: String, expires: i64) -> Result<()> {
        let stat = Self::stat_of(cfg, id)?;
        let mut idx = self.inner.index.lock();
        idx.ensure_loaded(&cfg.clips_folder);
        let mut dirty = false;
        let _ = idx.info_for(&stat, &mut dirty);
        let info = idx.get_mut_ci(&stat.name).unwrap();
        info.link_url = Some(url);
        info.link_expires = expires;
        idx.save();
        Ok(())
    }

    pub fn clear_link(&self, cfg: &Config, id: &str) -> Result<()> {
        let stat = Self::stat_of(cfg, id)?;
        let mut idx = self.inner.index.lock();
        idx.ensure_loaded(&cfg.clips_folder);
        let mut dirty = false;
        let _ = idx.info_for(&stat, &mut dirty);
        let info = idx.get_mut_ci(&stat.name).unwrap();
        if info.link_url.is_some() || info.link_expires != 0 {
            info.link_url = None;
            info.link_expires = 0;
            idx.save();
        }
        Ok(())
    }

    pub fn set_audio(&self, cfg: &Config, id: &str, audio: i32) -> Result<ClipEntry> {
        let stat = Self::stat_of(cfg, id)?;
        let mut idx = self.inner.index.lock();
        idx.ensure_loaded(&cfg.clips_folder);
        let mut dirty = false;
        let _ = idx.info_for(&stat, &mut dirty);
        let info = idx.get_mut_ci(&stat.name).unwrap();
        info.audio = audio.max(0);
        let cloned = info.clone();
        idx.save();
        Ok(self.to_entry(&stat, &cloned))
    }

    pub fn set_audio_mix(&self, cfg: &Config, id: &str, mix: Vec<TrackMix>) -> Result<ClipEntry> {
        let stat = Self::stat_of(cfg, id)?;
        let mut idx = self.inner.index.lock();
        idx.ensure_loaded(&cfg.clips_folder);
        let mut dirty = false;
        let _ = idx.info_for(&stat, &mut dirty);
        let info = idx.get_mut_ci(&stat.name).unwrap();
        info.audio = 0;
        info.mix = if mix.is_empty() { None } else { Some(mix) };
        let cloned = info.clone();
        idx.save();
        Ok(self.to_entry(&stat, &cloned))
    }

    pub fn invalidate_timeline(&self, cfg: &Config, id: &str) -> Result<()> {
        let stat = Self::stat_of(cfg, id)?;
        {
            let mut idx = self.inner.index.lock();
            idx.ensure_loaded(&cfg.clips_folder);
            let mut dirty = false;
            let _ = idx.info_for(&stat, &mut dirty);
            if let Some(info) = idx.get_mut_ci(&stat.name) {
                let copy = info.clone();
                self.delete_thumb_files(&copy);
                info.thumb = None;
                info.timeline = None;
                info.size = 0;
                info.mtime = 0;
            }
            idx.save();
        }
        self.queue_thumb(cfg, &stat.name);
        Ok(())
    }

    /// Synchronously probes exact duration/resolution and generates a fresh thumbnail for `id`,
    /// persisting `library.json` immediately so trim/replace returns complete fresh metadata.
    pub fn refresh_clip_sync(
        &self,
        cfg: &Config,
        ffmpeg_exe: &Path,
        id: &str,
    ) -> Result<ClipEntry> {
        {
            let mut slot = self.inner.ffmpeg_exe.lock();
            if slot.is_none() {
                *slot = Some(ffmpeg_exe.to_path_buf());
            }
        }
        let stat = Self::stat_of(cfg, id)?;
        {
            let mut idx = self.inner.index.lock();
            idx.ensure_loaded(&cfg.clips_folder);
            let mut dirty = false;
            let _ = idx.info_for(&stat, &mut dirty);
            if let Some(info) = idx.get_mut_ci(&stat.name) {
                let copy = info.clone();
                self.delete_thumb_files(&copy);
                info.thumb = None;
                info.timeline = None;
                info.size = 0;
                info.mtime = 0;
            }
            idx.save();
        }
        let _ = self.make_thumb(cfg, &stat.name);
        self.save(cfg);
        self.get(cfg, &stat.name)
    }

    /// Sends the clip to the system Recycle Bin and removes it from `library.json`.
    pub fn delete(&self, cfg: &Config, id: &str) -> Result<()> {
        let stat = Self::stat_of(cfg, id)?;
        trash::delete(&stat.path).context("Couldn't move clip to Recycle Bin")?;
        let mut idx = self.inner.index.lock();
        idx.ensure_loaded(&cfg.clips_folder);
        if let Some(removed) = idx.remove_ci(&stat.name) {
            self.delete_thumb_files(&removed);
            idx.save();
        }
        Ok(())
    }

    /// Total bytes used by auto-deletable clips (`source == "recorded"` and `!favorite`).
    pub fn auto_deletable_bytes(&self, cfg: &Config) -> u64 {
        let files = Self::scan_files(cfg);
        let mut idx = self.inner.index.lock();
        idx.ensure_loaded(&cfg.clips_folder);
        let mut dirty = false;
        let mut total = 0u64;
        for f in &files {
            let info = idx.info_for(f, &mut dirty);
            if info.source == "recorded" && !info.favorite {
                total += f.size;
            }
        }
        if dirty {
            idx.save();
        }
        total
    }

    /// Deletes the oldest recorded, non-favorite clips until their total size fits `cfg.max_storage_gb`.
    /// Never deletes favorites, imported clips, or Medal clips.
    pub fn enforce_cap(&self, cfg: &Config, keep: Option<&str>) {
        let cap_bytes = (cfg.max_storage_gb.max(1) as u64) * 1024 * 1024 * 1024;
        self.enforce_cap_bytes(cfg, cap_bytes, keep);
    }

    /// Same as `enforce_cap`, with an explicit byte budget (convenient for tests).
    pub fn enforce_cap_bytes(&self, cfg: &Config, cap_bytes: u64, keep: Option<&str>) {
        let files = Self::scan_files(cfg);
        let mut idx = self.inner.index.lock();
        idx.ensure_loaded(&cfg.clips_folder);
        if idx.unreadable {
            tracing::warn!("Storage limit skipped: clip index unreadable");
            return;
        }
        let mut dirty = false;
        let mut candidates: Vec<(FileStat, ClipInfo)> = files
            .into_iter()
            .filter_map(|f| {
                let info = idx.info_for(&f, &mut dirty);
                if info.source == "recorded" && !info.favorite {
                    Some((f, info))
                } else {
                    None
                }
            })
            .collect();
        candidates.sort_by_key(|(_, info)| info.created);

        let mut total: u64 = candidates.iter().map(|(f, _)| f.size).sum();
        for (f, info) in candidates {
            if total <= cap_bytes {
                break;
            }
            if keep.is_some_and(|k| k.eq_ignore_ascii_case(&f.name)) {
                continue;
            }
            if fs::remove_file(&f.path).is_ok() {
                total = total.saturating_sub(f.size);
                self.delete_thumb_files(&info);
                idx.remove_ci(&f.name);
                dirty = true;
                tracing::info!("Storage limit: deleted {}", f.name);
            }
        }
        if dirty {
            idx.save();
        }
    }

    /// Builds or loads the 20-frame filmstrip, 300-bucket RMS waveforms, and `.m4a` stems for live mixing.
    pub fn ensure_timeline(
        &self,
        cfg: &Config,
        ffmpeg_exe: &Path,
        id: &str,
    ) -> Result<TimelineData> {
        let stat = Self::stat_of(cfg, id)?;
        let key = short_hash(&format!(
            "{}|{}|{}",
            stat.path.display(),
            stat.size,
            stat.mtime_ticks
        ));
        let data_path = self.inner.thumb_dir.join(format!("{key}-timeline.json"));

        let cached: CachedTimeline = {
            let _guard = self.inner.timeline_lock.lock();
            if let Ok(txt) = fs::read_to_string(&data_path)
                && let Ok(parsed) = serde_json::from_str::<CachedTimeline>(&txt)
            {
                parsed
            } else {
                fs::create_dir_all(&self.inner.thumb_dir)?;
                let media = Ffmpeg::probe(ffmpeg_exe, &stat.path);
                let strip_name = format!("{key}-strip.jpg");
                let strip_full = self.inner.thumb_dir.join(&strip_name);
                let strip = if Self::make_strip(ffmpeg_exe, &stat.path, media.duration, &strip_full)
                {
                    Some(strip_name)
                } else {
                    None
                };
                let tracks = Self::build_waveforms(ffmpeg_exe, &stat.path, &media);
                let built = CachedTimeline {
                    strip,
                    frames: STRIP_FRAMES,
                    tracks,
                };
                if media.duration > 0.0 {
                    if let Ok(json) = serde_json::to_string(&built) {
                        let _ = fs::write(&data_path, json);
                    }
                    let mut idx = self.inner.index.lock();
                    idx.ensure_loaded(&cfg.clips_folder);
                    let mut dirty = false;
                    let _ = idx.info_for(&stat, &mut dirty);
                    if let Some(info) = idx.get_mut_ci(&stat.name)
                        && info.timeline.as_deref() != Some(key.as_str())
                    {
                        let old = info.timeline.clone();
                        self.delete_timeline_files(old.as_deref());
                        info.timeline = Some(key.clone());
                        idx.save();
                    }
                }
                built
            }
        };

        let mut tracks: Vec<TimelineTrack> = Vec::with_capacity(cached.tracks.len());
        let total = cached.tracks.len();
        for (k, src) in cached.tracks.iter().enumerate() {
            let mut kind = src.kind.clone();
            if kind == "other" && !src.name.is_empty() {
                kind = track_kind(&src.name, k, total, false).to_string();
            }
            let user = if kind == "discord-user" {
                src.name
                    .split_once(':')
                    .map(|(_, rest)| rest.trim().to_string())
                    .or_else(|| Some(src.name.clone()))
            } else {
                None
            };
            tracks.push(TimelineTrack {
                index: k,
                name: src.name.clone(),
                kind,
                user,
                wave: src.wave.clone(),
                stem_path: None,
            });
        }

        let kinds_ref: Vec<&str> = tracks.iter().map(|t| t.kind.as_str()).collect();
        let (editable, _) = editable_track_indices(&kinds_ref);
        if editable.len() >= 2 {
            self.ensure_stems(ffmpeg_exe, &stat.path, &key, &editable);
            for idx_num in editable {
                let stem = self.inner.preview_dir.join(format!("{key}-t{idx_num}.m4a"));
                if stem.is_file()
                    && let Some(tr) = tracks.get_mut(idx_num)
                {
                    tr.stem_path = Some(stem);
                }
            }
        }

        Ok(TimelineData {
            strip_path: cached.strip.map(|s| self.inner.thumb_dir.join(s)),
            frames: cached.frames,
            tracks,
        })
    }

    fn ensure_stems(&self, ffmpeg_exe: &Path, clip_path: &Path, key: &str, indices: &[usize]) {
        let _guard = self.inner.timeline_lock.lock();
        let missing: Vec<usize> = indices
            .iter()
            .copied()
            .filter(|k| !self.inner.preview_dir.join(format!("{key}-t{k}.m4a")).is_file())
            .collect();
        if missing.is_empty() {
            return;
        }
        let _ = fs::create_dir_all(&self.inner.preview_dir);
        let tag = &Uuid::new_v4().simple().to_string()[..8];
        let tmps: Vec<PathBuf> = missing
            .iter()
            .map(|k| {
                self.inner
                    .preview_dir
                    .join(format!("{key}-t{k}.{tag}.tmp.m4a"))
            })
            .collect();

        let ok = Self::run_stem_extract(ffmpeg_exe, clip_path, &missing, &tmps, true)
            || Self::run_stem_extract(ffmpeg_exe, clip_path, &missing, &tmps, false);
        if ok {
            for (i, &k) in missing.iter().enumerate() {
                let dest = self.inner.preview_dir.join(format!("{key}-t{k}.m4a"));
                if !dest.exists()
                    && fs::metadata(&tmps[i]).is_ok_and(|m| m.len() > 0)
                {
                    let _ = fs::rename(&tmps[i], &dest);
                }
            }
        }
        for t in tmps {
            let _ = fs::remove_file(t);
        }
    }

    fn run_stem_extract(
        ffmpeg_exe: &Path,
        clip_path: &Path,
        indices: &[usize],
        outputs: &[PathBuf],
        copy: bool,
    ) -> bool {
        let mut args = vec![
            "-hide_banner".to_string(),
            "-loglevel".into(),
            "error".into(),
            "-y".into(),
            "-i".into(),
            clip_path.to_string_lossy().into_owned(),
        ];
        for (i, &k) in indices.iter().enumerate() {
            args.extend(["-map".into(), format!("0:a:{k}")]);
            if copy {
                args.extend(["-c:a".into(), "copy".into()]);
            } else {
                args.extend([
                    "-c:a".into(),
                    "aac".into(),
                    "-b:a".into(),
                    "160k".into(),
                    "-ac".into(),
                    "2".into(),
                    "-ar".into(),
                    "48000".into(),
                ]);
            }
            args.extend([
                "-movflags".into(),
                "+faststart".into(),
                outputs[i].to_string_lossy().into_owned(),
            ]);
        }
        match Ffmpeg::run(ffmpeg_exe, &args, None, None) {
            Ok((0, _)) => true,
            Ok((_, err)) => {
                tracing::warn!(
                    "stems ({}): {}",
                    if copy { "copy" } else { "aac" },
                    Ffmpeg::last_line(&err)
                );
                false
            }
            Err(_) => false,
        }
    }

    fn make_strip(ffmpeg_exe: &Path, path: &Path, duration: f64, output: &Path) -> bool {
        if duration <= 0.0 {
            return false;
        }
        let mut args = vec![
            "-hide_banner".to_string(),
            "-loglevel".into(),
            "error".into(),
            "-y".into(),
        ];
        let mut graph = String::new();
        let path_str = path.to_string_lossy().into_owned();
        for i in 0..STRIP_FRAMES {
            let at = ((i as f64 + 0.5) * duration / STRIP_FRAMES as f64)
                .min((duration - 0.1).max(0.0));
            args.extend([
                "-noaccurate_seek".into(),
                "-ss".into(),
                Ffmpeg::num(at),
                "-i".into(),
                path_str.clone(),
            ]);
            graph.push_str(&format!(
                "[{i}:v:0]scale=160:90:force_original_aspect_ratio=decrease,pad=160:90:-1:-1,setsar=1,format=yuv420p[v{i}];"
            ));
        }
        for i in 0..STRIP_FRAMES {
            graph.push_str(&format!("[v{i}]"));
        }
        graph.push_str(&format!("hstack=inputs={STRIP_FRAMES}"));

        args.extend([
            "-filter_complex".into(),
            graph,
            "-frames:v".into(),
            "1".into(),
            "-q:v".into(),
            "5".into(),
            output.to_string_lossy().into_owned(),
        ]);

        match Ffmpeg::run(ffmpeg_exe, &args, None, None) {
            Ok((0, _)) => output.is_file(),
            Ok((_, err)) => {
                tracing::warn!("filmstrip: {}", Ffmpeg::last_line(&err));
                false
            }
            Err(_) => false,
        }
    }

    fn build_waveforms(
        ffmpeg_exe: &Path,
        path: &Path,
        media: &MediaInfo,
    ) -> Vec<CachedTimelineTrack> {
        let n = media.audio.len();
        if n == 0 {
            return Vec::new();
        }
        let tmp = std::env::temp_dir()
            .join("LiteClip")
            .join(format!("wave-{}", Uuid::new_v4().simple()));
        if fs::create_dir_all(&tmp).is_err() {
            return Vec::new();
        }
        let rate = if media.duration > 1800.0 {
            1000
        } else if media.duration > 600.0 {
            2000
        } else {
            8000
        };

        let mut args = vec![
            "-hide_banner".to_string(),
            "-loglevel".into(),
            "error".into(),
            "-y".into(),
            "-i".into(),
            path.to_string_lossy().into_owned(),
        ];
        for k in 0..n {
            let raw = tmp.join(format!("{k}.raw"));
            args.extend([
                "-map".into(),
                format!("0:a:{k}"),
                "-ac".into(),
                "1".into(),
                "-ar".into(),
                rate.to_string(),
                "-f".into(),
                "s16le".into(),
                raw.to_string_lossy().into_owned(),
            ]);
        }
        let _ = Ffmpeg::run(ffmpeg_exe, &args, None, None);

        let unnamed = media.audio.iter().all(|t| t.is_empty());
        let mut tracks = Vec::with_capacity(n);
        for k in 0..n {
            let raw = tmp.join(format!("{k}.raw"));
            let wave = fs::read(&raw)
                .map(|bytes| compute_waveform_envelope(&bytes, 300))
                .unwrap_or_default();
            tracks.push(CachedTimelineTrack {
                index: k,
                name: if media.audio[k].is_empty() {
                    format!("Track {}", k + 1)
                } else {
                    media.audio[k].clone()
                },
                kind: track_kind(&media.audio[k], k, n, unnamed).to_string(),
                wave,
            });
        }
        let _ = fs::remove_dir_all(&tmp);
        tracks
    }

    pub fn clear_previews(&self) {
        let _ = fs::remove_dir_all(&self.inner.preview_dir);
    }

    /// Imports video files/folders into `cfg.clips_folder`, remuxing or transcoding non-MP4 files.
    pub fn import_files(
        &self,
        cfg: &Config,
        ffmpeg_exe: &Path,
        enc: Option<&Encoder>,
        paths: &[PathBuf],
        progress: &dyn Fn(usize, usize, f64),
    ) -> Result<usize> {
        let mut files = Vec::new();
        for p in paths {
            if p.is_dir() {
                if let Ok(rd) = fs::read_dir(p) {
                    let mut dir_files: Vec<PathBuf> = rd
                        .flatten()
                        .map(|e| e.path())
                        .filter(|fp| fp.is_file() && Self::is_video(fp))
                        .collect();
                    dir_files.sort();
                    files.extend(dir_files);
                }
            } else if p.is_file() && Self::is_video(p) {
                files.push(p.clone());
            }
        }
        if files.is_empty() {
            return Err(anyhow!(
                "No video files there (MP4, MOV, MKV, WEBM, AVI...)."
            ));
        }

        fs::create_dir_all(&cfg.clips_folder)?;
        let lib_canon = cfg
            .clips_folder
            .canonicalize()
            .unwrap_or_else(|_| cfg.clips_folder.clone());
        let mut added = 0usize;
        let mut last_err: Option<String> = None;

        for (i, src) in files.iter().enumerate() {
            if let Some(parent) = src.parent() {
                let p_canon = parent.canonicalize().unwrap_or_else(|_| parent.to_path_buf());
                if p_canon
                    .to_string_lossy()
                    .eq_ignore_ascii_case(&lib_canon.to_string_lossy())
                {
                    continue;
                }
            }
            let stem = src
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_else(|| "Video".into());
            let dest = reserve_name(&cfg.clips_folder, &safe_name(&stem))?;
            let total = files.len();
            let cb = |frac: f64| progress(i, total, frac);
            match Self::import_one(ffmpeg_exe, enc, src, &dest, &cb) {
                Ok(()) => {
                    let created = fs::metadata(src)
                        .and_then(|m| m.modified())
                        .map(clock::system_time_to_unix_ms)
                        .unwrap_or_else(|_| clock::unix_ms_now());
                    let info = ClipInfo {
                        source: "imported".into(),
                        created,
                        ..Default::default()
                    };
                    self.add(cfg, &dest, info, false);
                    added += 1;
                }
                Err(e) => {
                    let _ = fs::remove_file(&dest);
                    last_err = Some(e.to_string());
                    tracing::warn!("import {}: {e}", src.display());
                }
            }
        }
        self.save(cfg);
        if added == 0
            && let Some(err) = last_err
        {
            return Err(anyhow!(err));
        }
        Ok(added)
    }

    fn import_one(
        ffmpeg_exe: &Path,
        enc: Option<&Encoder>,
        src: &Path,
        dest: &Path,
        progress: &dyn Fn(f64),
    ) -> Result<()> {
        let ext = src
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        if ext == "mp4" || ext == "m4v" {
            return copy_file_with_progress(src, dest, progress);
        }
        let media = Ffmpeg::probe(ffmpeg_exe, src);
        let dur = (media.duration > 0.0).then_some(media.duration);
        let src_s = src.to_string_lossy().into_owned();
        let dst_s = dest.to_string_lossy().into_owned();

        // Fast lossless remux first.
        let copy_args: Vec<String> = vec![
            "-hide_banner".into(),
            "-loglevel".into(),
            "error".into(),
            "-y".into(),
            "-i".into(),
            src_s.clone(),
            "-map".into(),
            "0:v:0".into(),
            "-map".into(),
            "0:a?".into(),
            "-c".into(),
            "copy".into(),
            "-movflags".into(),
            "+faststart".into(),
            dst_s.clone(),
        ];
        if let Ok((0, _)) = Ffmpeg::run(ffmpeg_exe, &copy_args, dur, Some(progress)) {
            return Ok(());
        }

        // GPU transcode fallback.
        if let Some(e) = enc {
            for gpu in [true, false] {
                let mut args = vec![
                    "-hide_banner".into(),
                    "-loglevel".into(),
                    "error".into(),
                    "-y".into(),
                ];
                args.extend(e.decode_args(gpu));
                args.extend([
                    "-i".into(),
                    src_s.clone(),
                    "-map".into(),
                    "0:v:0".into(),
                    "-map".into(),
                    "0:a?".into(),
                ]);
                if let Some(vf) = e.video_filter(gpu, 0) {
                    args.extend(["-vf".into(), vf]);
                }
                args.extend(e.hevc_args(23, false));
                args.extend([
                    "-c:a".into(),
                    "aac".into(),
                    "-b:a".into(),
                    "160k".into(),
                    "-movflags".into(),
                    "+faststart".into(),
                    dst_s.clone(),
                ]);
                if let Ok((0, _)) = Ffmpeg::run(ffmpeg_exe, &args, dur, Some(progress)) {
                    return Ok(());
                }
            }
        }

        // CPU libx264 last-resort fallback.
        let cpu_args: Vec<String> = vec![
            "-hide_banner".into(),
            "-loglevel".into(),
            "error".into(),
            "-y".into(),
            "-i".into(),
            src_s,
            "-map".into(),
            "0:v:0".into(),
            "-map".into(),
            "0:a?".into(),
            "-vf".into(),
            "format=yuv420p".into(),
            "-c:v".into(),
            "libx264".into(),
            "-preset".into(),
            "veryfast".into(),
            "-crf".into(),
            "22".into(),
            "-c:a".into(),
            "aac".into(),
            "-b:a".into(),
            "160k".into(),
            "-movflags".into(),
            "+faststart".into(),
            dst_s,
        ];
        let (code, err) = Ffmpeg::run(ffmpeg_exe, &cpu_args, dur, Some(progress))?;
        if code == 0 {
            Ok(())
        } else {
            Err(anyhow!(
                "Couldn't convert {}: {}",
                src.file_name().unwrap_or_default().to_string_lossy(),
                Ffmpeg::last_line(&err)
            ))
        }
    }

    /// Populates known media metadata & copies an existing thumbnail (e.g. from Medal DB).
    pub fn set_known_details(
        &self,
        info: &mut ClipInfo,
        path: &Path,
        media: &MediaInfo,
        thumb_source: Option<&Path>,
    ) {
        let Some(stat) = FileStat::from_path(path.to_path_buf()) else {
            return;
        };
        info.size = stat.size as i64;
        info.mtime = stat.mtime_ticks;
        info.duration = media.duration;
        info.width = media.width;
        info.height = media.height;
        info.codec = if media.codec.is_empty() {
            None
        } else {
            Some(media.codec.clone())
        };
        if let Some(src) = thumb_source
            && src.is_file()
        {
            let _ = fs::create_dir_all(&self.inner.thumb_dir);
            let thumb = format!(
                "{}.jpg",
                short_hash(&format!(
                    "{}|{}|{}",
                    stat.path.display(),
                    stat.size,
                    stat.mtime_ticks
                ))
            );
            if fs::copy(src, self.inner.thumb_dir.join(&thumb)).is_ok() {
                info.thumb = Some(thumb);
            }
        }
        if media.duration <= 0.0 {
            info.thumb = None;
        }
    }

    /// Queues background 480px JPEG thumbnail generation (non-blocking).
    pub fn queue_thumb(&self, cfg: &Config, name: &str) {
        if self.inner.ffmpeg_exe.lock().is_none() {
            return;
        }
        let mut tw = self.inner.thumb_worker.lock();
        tw.cfg = Some(cfg.clone());
        let key = name.to_ascii_lowercase();
        if tw.queued.insert(key) {
            tw.queue.push_back(name.to_string());
        }
        if tw.running {
            return;
        }
        tw.running = true;
        let lib = self.clone();
        let _ = std::thread::Builder::new()
            .name("liteclip-thumbs".into())
            .spawn(move || lib.thumb_loop());
    }

    fn thumb_loop(&self) {
        let mut since_save = 0usize;
        loop {
            let (name, cfg) = {
                let mut tw = self.inner.thumb_worker.lock();
                match tw.queue.pop_front() {
                    Some(n) => {
                        tw.queued.remove(&n.to_ascii_lowercase());
                        let Some(c) = tw.cfg.clone() else {
                            tw.running = false;
                            return;
                        };
                        (n, c)
                    }
                    None => {
                        tw.running = false;
                        if since_save > 0
                            && let Some(ref c) = tw.cfg
                        {
                            self.save(c);
                        }
                        return;
                    }
                }
            };
            if self.make_thumb(&cfg, &name) {
                since_save += 1;
                if since_save >= 25 {
                    self.save(&cfg);
                    since_save = 0;
                }
            }
        }
    }

    fn make_thumb(&self, cfg: &Config, name: &str) -> bool {
        let Some(ffmpeg_exe) = self.inner.ffmpeg_exe.lock().clone() else {
            return false;
        };
        let Some(stat) = FileStat::from_path(cfg.clips_folder.join(name)) else {
            return false;
        };
        if stat.size == 0 {
            return false;
        }
        {
            let idx = self.inner.index.lock();
            if idx.folder == cfg.clips_folder
                && let Some(key) = idx.find_key(name)
            {
                let existing = &idx.entries[&key];
                if Self::is_fresh(&stat, existing) && existing.thumb.is_some() {
                    return false;
                }
            }
        }

        let _ = fs::create_dir_all(&self.inner.thumb_dir);
        let thumb = format!(
            "{}.jpg",
            short_hash(&format!(
                "{}|{}|{}",
                stat.path.display(),
                stat.size,
                stat.mtime_ticks
            ))
        );
        let out_path = self.inner.thumb_dir.join(&thumb);
        let mut media = MediaInfo::default();
        for seek in [Some("1"), None] {
            let mut args = vec!["-hide_banner".to_string(), "-y".into()];
            if let Some(s) = seek {
                args.extend(["-ss".into(), s.into()]);
            }
            args.extend([
                "-i".into(),
                stat.path.to_string_lossy().into_owned(),
                "-frames:v".into(),
                "1".into(),
                "-vf".into(),
                "scale=480:-2".into(),
                "-q:v".into(),
                "4".into(),
                out_path.to_string_lossy().into_owned(),
            ]);
            if let Ok((_, err)) = Ffmpeg::run(&ffmpeg_exe, &args, None, None) {
                media = Ffmpeg::parse_info(&err);
                if fs::metadata(&out_path).is_ok_and(|m| m.len() > 0) {
                    break;
                }
            }
        }

        let entry = {
            let mut idx = self.inner.index.lock();
            if idx.folder != cfg.clips_folder {
                return false;
            }
            let Some(info) = idx.get_mut_ci(name) else {
                return false;
            };
            if info.thumb.as_deref() != Some(thumb.as_str()) {
                let old = info.clone();
                self.delete_thumb_files(&old);
            }
            info.size = stat.size as i64;
            info.mtime = stat.mtime_ticks;
            info.duration = media.duration;
            info.width = media.width;
            info.height = media.height;
            info.codec = if media.codec.is_empty() {
                None
            } else {
                Some(media.codec)
            };
            info.thumb = if out_path.is_file() {
                Some(thumb)
            } else {
                None
            };
            self.to_entry(&stat, info)
        };

        if let Some(cb) = self.inner.on_clip_updated.lock().clone() {
            cb(entry);
        }
        true
    }
}
