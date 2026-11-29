use crate::clip_saver::reserve_name;
use crate::clock;
use crate::config::Config;
use crate::encoders::Encoder;
use crate::ffmpeg::{Ffmpeg, MediaInfo};
use crate::library::{ClipInfo, Library, safe_name};
use crate::share;
use crate::win32;
use regex::Regex;
use rusqlite::{Connection, OpenFlags, types::ValueRef};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Number, Value};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;
use uuid::Uuid;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MedalClip {
    pub path: PathBuf,
    pub thumb: Option<PathBuf>,
    pub title: Option<String>,
    pub game: Option<String>,
    pub id: Option<String>,
    pub created: i64,
    pub favorite: bool,
    pub named: bool,
    pub bytes: u64,
    pub media: MediaInfo,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct MedalImportResult {
    pub imported: usize,
    pub compressed: usize,
    pub skipped: usize,
    pub saved_bytes: u64,
    pub cancelled: bool,
    pub error: Option<String>,
}

fn medal_app_data() -> PathBuf {
    dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("Medal")
}

/// Returns true if Medal.tv is currently running.
pub fn is_medal_running() -> bool {
    win32::find_process_tree_root(&["Medal.exe"]) != 0
}

fn is_emoji_char(c: char) -> bool {
    let cp = c as u32;
    cp >= 0x1_0000
        || matches!(
            cp,
            0x200D
                | 0xFE0F
                | 0x20E3
                | 0x2300..=0x27BF
                | 0x2900..=0x2BFF
                | 0x3030
                | 0x303D
                | 0x3297
                | 0x3299
        )
}

/// Returns true if the user explicitly named (or starred) this Medal clip,
/// as opposed to Medal's auto-generated date/event titles (`"<Game> 2025-10-01 12:30"`, `"🎯Headshot x2 - Mirage"`, `"Untitled..."`).
pub fn is_named(title: Option<&str>, favorite: bool) -> bool {
    static DATE_TITLE: OnceLock<Regex> = OnceLock::new();
    static EVENT_TITLE: OnceLock<Regex> = OnceLock::new();

    if favorite {
        return true;
    }
    let t = title.unwrap_or("").trim();
    if t.is_empty() || t.to_ascii_lowercase().starts_with("untitled") {
        return false;
    }

    let date_re = DATE_TITLE.get_or_init(|| {
        Regex::new(r"\d{1,4}[./-]\d{1,2}[./-]\d{1,4}[ ,T]+\d{1,2}[:.]\d{2}([:.]\d{2})?(\s*[AaPp]\.?[Mm]\.?)?\s*$").unwrap()
    });
    if date_re.is_match(t) {
        return false;
    }

    let first_ch = t.chars().next().unwrap();
    if !is_emoji_char(first_ch) {
        return true;
    }

    let rest: String = t.chars().filter(|&c| !is_emoji_char(c)).collect();
    let ev = r"(\d+K|Kill|Headshot|One Tap|Death|Assist|Ace|Clutch|Win|Victory|Knife Kill|No ?Scope|Wallbang|Collateral|(Double|Triple|Quadra|Penta|Multi) ?Kill)(\s*x\d+)?";
    let event_re = EVENT_TITLE.get_or_init(|| {
        Regex::new(&format!(r"(?i)^\s*{ev}([\s,]+{ev})*(\s+-\s+\S.*)?\s*$")).unwrap()
    });
    !event_re.is_match(&rest)
}

/// Decodes SQLite 3.45+ binary JSONB blobs into `serde_json::Value`.
pub fn decode_jsonb(bytes: &[u8]) -> Option<Value> {
    let mut pos = 0usize;
    read_jsonb(bytes, &mut pos)
}

fn read_jsonb(b: &[u8], pos: &mut usize) -> Option<Value> {
    if *pos >= b.len() {
        return None;
    }
    let header = b[*pos];
    let ty = header & 0x0F;
    let size_code = header >> 4;
    *pos += 1;

    let size: usize = if size_code <= 11 {
        size_code as usize
    } else {
        let nbytes = match size_code {
            12 => 1,
            13 => 2,
            14 => 4,
            _ => 8,
        };
        if *pos + nbytes > b.len() {
            return None;
        }
        let mut s = 0u64;
        for _ in 0..nbytes {
            s = (s << 8) | (b[*pos] as u64);
            *pos += 1;
        }
        usize::try_from(s).ok()?
    };

    let start = *pos;
    let end = start.checked_add(size)?;
    if end > b.len() {
        return None;
    }
    *pos = end;

    match ty {
        0 => Some(Value::Null),
        1 => Some(Value::Bool(true)),
        2 => Some(Value::Bool(false)),
        3..=6 => {
            let t = std::str::from_utf8(&b[start..end]).ok()?;
            if (ty == 3 || ty == 4) && let Ok(i) = t.parse::<i64>() {
                return Some(Value::Number(i.into()));
            }
            if ty == 4
                && let Some(hex_part) = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X"))
                && let Ok(i) = i64::from_str_radix(hex_part, 16)
            {
                return Some(Value::Number(i.into()));
            }
            if let Ok(f) = t.parse::<f64>()
                && let Some(num) = Number::from_f64(f)
            {
                return Some(Value::Number(num));
            }
            Some(Value::String(t.to_string()))
        }
        7 | 10 => Some(Value::String(
            String::from_utf8_lossy(&b[start..end]).into_owned(),
        )),
        8 | 9 => {
            let raw = String::from_utf8_lossy(&b[start..end]);
            let unescaped = serde_json::from_str::<String>(&format!("\"{raw}\""))
                .unwrap_or_else(|_| raw.into_owned());
            Some(Value::String(unescaped))
        }
        11 => {
            let mut arr = Vec::new();
            let mut p = start;
            while p < end {
                arr.push(read_jsonb(b, &mut p)?);
            }
            Some(Value::Array(arr))
        }
        12 => {
            let mut map = Map::new();
            let mut p = start;
            while p < end {
                let key = match read_jsonb(b, &mut p)? {
                    Value::String(s) => s,
                    _ => String::new(),
                };
                let val = if p < end {
                    read_jsonb(b, &mut p)?
                } else {
                    Value::Null
                };
                map.insert(key, val);
            }
            Some(Value::Object(map))
        }
        _ => Some(Value::Null),
    }
}

fn value_from_cell(cell: ValueRef<'_>) -> Option<Value> {
    match cell {
        ValueRef::Text(t) => {
            let s = std::str::from_utf8(t).ok()?;
            serde_json::from_str(s)
                .ok()
                .or_else(|| Some(Value::String(s.to_string())))
        }
        ValueRef::Blob(b) => {
            if b.is_empty() {
                return None;
            }
            if b[0] == b'{'
                && let Ok(s) = std::str::from_utf8(b)
                && let Ok(v) = serde_json::from_str(s)
            {
                return Some(v);
            }
            decode_jsonb(b)
        }
        ValueRef::Integer(i) => Some(Value::Number(i.into())),
        ValueRef::Real(f) => Number::from_f64(f).map(Value::Number),
        ValueRef::Null => None,
    }
}

fn json_num(v: Option<&Value>) -> f64 {
    match v {
        Some(Value::Number(n)) => n.as_f64().unwrap_or(0.0),
        Some(Value::String(s)) => s.parse::<f64>().unwrap_or(0.0),
        _ => 0.0,
    }
}

fn json_str<'a>(v: Option<&'a Value>) -> Option<&'a str> {
    v.and_then(|x| x.as_str()).filter(|s| !s.is_empty())
}

fn clip_folder() -> Option<PathBuf> {
    for candidate in win32::read_medal_clip_folders() {
        let p = PathBuf::from(&candidate);
        if p.is_dir() {
            return Some(p);
        }
    }
    let settings = medal_app_data().join("store").join("settings.json");
    if let Ok(txt) = fs::read_to_string(&settings)
        && let Ok(root) = serde_json::from_str::<Value>(&txt)
        && let Some(dir) = root
            .get("recorder")
            .and_then(|r| r.get("clipFolder"))
            .and_then(|v| v.as_str())
    {
        let p = PathBuf::from(dir);
        if p.is_dir() {
            return Some(p);
        }
    }
    let def = PathBuf::from(r"C:\Medal");
    if def.is_dir() {
        Some(def)
    } else {
        None
    }
}

fn rebase(path: Option<&str>, folder: Option<&Path>) -> Option<PathBuf> {
    let raw = path?;
    if raw.is_empty() {
        return None;
    }
    let p = PathBuf::from(raw);
    if p.is_file() || folder.is_none() {
        return Some(p);
    }
    let base = folder.unwrap();
    let lower = raw.to_ascii_lowercase();
    for part in ["\\clips\\", "\\edits\\", "\\thumbnails\\", "\\.thumbnails\\"] {
        if let Some(idx) = lower.find(part) {
            let candidate = base.join(&raw[idx + 1..]);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    Some(p)
}

fn tombstoned(path: &Path) -> bool {
    let direct = PathBuf::from(format!("{}.tombstone", path.display()));
    let swapped = path.with_extension("tombstone");
    direct.exists() || swapped.exists()
}

fn game_from_folder(path: &Path) -> Option<String> {
    let dir = path.parent()?;
    let parent = dir.parent()?.file_name()?.to_str()?;
    if parent.eq_ignore_ascii_case("Clips") {
        dir.file_name().map(|s| s.to_string_lossy().into_owned())
    } else {
        None
    }
}

/// Scans Medal.tv's SQLite database (`medal-*.db`), `clips.json`, or `Clips/<Game>/*.mp4`
/// for clips not yet imported into LiteClip.
pub fn scan(cfg: &Config, library: &Library) -> (Vec<MedalClip>, Option<PathBuf>) {
    let mut folder = clip_folder();
    let app_data = medal_app_data();
    let mut found: Vec<MedalClip> = Vec::new();

    let mut dbs: Vec<PathBuf> = Vec::new();
    collect_medal_dbs(&app_data, &mut dbs);
    if dbs.is_empty()
        && let Some(ref f) = folder
    {
        collect_medal_dbs(&f.join("Databases"), &mut dbs);
    }
    for db in &dbs {
        if let Err(e) = read_database(db, &mut folder, &mut found) {
            tracing::warn!("Medal database {}: {}", db.display(), e);
        }
    }

    let old_store = app_data.join("store").join("clips.json");
    if found.is_empty() && old_store.is_file() {
        read_old_store(&old_store, folder.as_deref(), &mut found);
    }
    if found.is_empty()
        && let Some(ref f) = folder
    {
        read_folder(f, &mut found);
    }

    // Filter out already imported Medal IDs, duplicates, and missing files.
    let mut imported_ids: HashSet<String> = HashSet::new();
    for entry in library.list(cfg) {
        if entry.source == "medal"
            && let Ok(info) = library.info(cfg, &entry.id)
            && let Some(mid) = info.medal_id
        {
            imported_ids.insert(mid);
        }
    }

    let mut seen: HashSet<String> = HashSet::new();
    let mut result = Vec::new();
    for mut c in found {
        if !c.path.is_file() {
            continue;
        }
        let canon = c
            .path
            .canonicalize()
            .unwrap_or_else(|_| c.path.clone())
            .to_string_lossy()
            .to_ascii_lowercase();
        if !seen.insert(canon) {
            continue;
        }
        if c.id.as_ref().is_some_and(|id| imported_ids.contains(id)) {
            continue;
        }
        c.bytes = fs::metadata(&c.path).map_or(0, |m| m.len());
        result.push(c);
    }
    (result, folder)
}

fn collect_medal_dbs(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = fs::read_dir(dir) else { return };
    for entry in rd.flatten() {
        let p = entry.path();
        if let Some(name) = p.file_name().and_then(|s| s.to_str()) {
            let low = name.to_ascii_lowercase();
            if low.starts_with("medal-") && low.ends_with(".db") && p.is_file() {
                out.push(p);
            }
        }
    }
}

fn read_database(
    db: &Path,
    folder: &mut Option<PathBuf>,
    found: &mut Vec<MedalClip>,
) -> anyhow::Result<()> {
    let raw_str = db.to_string_lossy();
    let uri = format!(
        "file:{}?mode=ro",
        raw_str
            .replace('%', "%25")
            .replace('?', "%3f")
            .replace('#', "%23")
            .replace('\\', "/")
    );
    let con = Connection::open_with_flags(
        uri,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI,
    )?;

    if folder.is_none()
        && let Ok(mut stmt) = con.prepare("SELECT value FROM key_values WHERE key='ClipFolder'")
        && let Ok(mut rows) = stmt.query([])
        && let Ok(Some(row)) = rows.next()
        && let Ok(vref) = row.get_ref(0)
        && let Some(Value::String(s)) = value_from_cell(vref)
    {
        let p = PathBuf::from(&s);
        if p.is_dir() {
            *folder = Some(p);
        }
    }

    let base_q = "SELECT video_path, thumbnail_path, created_at, local_content_id, category_id, metadata FROM contents c WHERE video_path IS NOT NULL";
    let filtered_q = format!(
        "{base_q} AND NOT EXISTS (SELECT 1 FROM deleted_contents d WHERE d.local_content_id = c.local_content_id)"
    );

    let mut stmt = con
        .prepare(&filtered_q)
        .or_else(|_| con.prepare(base_q))?;
    let mut rows = stmt.query([])?;

    struct RawRow {
        video_path: Option<String>,
        thumb_path: Option<String>,
        created_at: f64,
        local_id: Option<String>,
        cat_id: Option<String>,
        meta: Value,
    }

    let mut parsed = Vec::new();
    let mut game_by_cat: HashMap<String, String> = HashMap::new();
    while let Some(row) = rows.next()? {
        let video_path: Option<String> = row.get(0).ok();
        let thumb_path: Option<String> = row.get(1).ok();
        let created_at = row
            .get_ref(2)
            .ok()
            .and_then(value_from_cell)
            .map(|v| json_num(Some(&v)))
            .unwrap_or(0.0);
        let local_id: Option<String> = row.get(3).ok();
        let cat_id: Option<String> = row.get(4).ok();
        let meta = row
            .get_ref(5)
            .ok()
            .and_then(value_from_cell)
            .unwrap_or_else(|| Value::Object(Map::new()));

        if let (Some(cat), Some(game)) = (
            cat_id.as_deref(),
            json_str(
                meta.get("remoteContent")
                    .and_then(|r| r.get("category"))
                    .and_then(|c| c.get("categoryName")),
            ),
        ) {
            game_by_cat.insert(cat.to_string(), game.to_string());
        }

        parsed.push(RawRow {
            video_path,
            thumb_path,
            created_at,
            local_id,
            cat_id,
            meta,
        });
    }

    for r in parsed {
        if json_num(
            r.meta
                .get("remoteContent")
                .and_then(|rc| rc.get("contentType")),
        ) as i64
            == 29
        {
            continue; // screenshot
        }
        let Some(path) = rebase(r.video_path.as_deref(), folder.as_deref()) else {
            continue;
        };
        if !Library::is_video(&path) || tombstoned(&path) {
            continue;
        }
        let thumb = rebase(r.thumb_path.as_deref(), folder.as_deref());
        let mut created = if r.created_at > 1e11 {
            r.created_at as i64
        } else {
            (r.created_at * 1000.0) as i64
        };
        if created <= 0 {
            created = fs::metadata(&path)
                .and_then(|m| m.modified())
                .map(clock::system_time_to_unix_ms)
                .unwrap_or(0);
        }
        let title = json_str(r.meta.get("title")).map(String::from);
        let favorite = r
            .meta
            .get("isFavorited")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let mut game = json_str(
            r.meta
                .get("remoteContent")
                .and_then(|rc| rc.get("category"))
                .and_then(|c| c.get("categoryName")),
        )
        .map(String::from);
        if game.is_none()
            && let Some(ref cat) = r.cat_id
        {
            game = game_by_cat.get(cat).cloned();
        }
        if game.is_none() {
            game = game_from_folder(&path);
        }

        let mut duration = json_num(r.meta.get("clipDuration"));
        if duration <= 0.0 {
            duration = json_num(
                r.meta
                    .get("remoteContent")
                    .and_then(|rc| rc.get("videoLengthSeconds")),
            );
        }
        let media = MediaInfo {
            duration,
            width: json_num(r.meta.get("width")) as i32,
            height: json_num(r.meta.get("height")) as i32,
            codec: json_str(r.meta.get("codecName"))
                .unwrap_or("")
                .to_string(),
            audio: Vec::new(),
            fps: 0.0,
        };
        let named = is_named(title.as_deref(), favorite);
        found.push(MedalClip {
            path,
            thumb,
            title,
            game,
            id: r.local_id,
            created,
            favorite,
            named,
            bytes: 0,
            media,
        });
    }
    Ok(())
}

fn read_old_store(file: &Path, folder: Option<&Path>, found: &mut Vec<MedalClip>) {
    let Ok(txt) = fs::read_to_string(file) else {
        return;
    };
    let Ok(Value::Object(root)) = serde_json::from_str::<Value>(&txt) else {
        return;
    };
    for (k, v) in root {
        let Some(obj) = v.as_object() else { continue };
        if json_num(obj.get("contentType")) as i64 == 29 {
            continue;
        }
        let Some(path) = rebase(json_str(obj.get("FilePath")), folder) else {
            continue;
        };
        if !Library::is_video(&path) || tombstoned(&path) {
            continue;
        }
        let title = json_str(obj.get("GameTitle")).map(String::from);
        let game = game_from_folder(&path);
        let mut created = (json_num(obj.get("TimeCreated")) * 1000.0) as i64;
        if created <= 0 {
            created = fs::metadata(&path)
                .and_then(|m| m.modified())
                .map(clock::system_time_to_unix_ms)
                .unwrap_or(0);
        }
        let thumb = rebase(json_str(obj.get("Image")), folder);
        let media = MediaInfo {
            duration: json_num(obj.get("duration")),
            ..Default::default()
        };
        let named = is_named(title.as_deref(), false);
        found.push(MedalClip {
            path,
            thumb,
            title,
            game,
            id: Some(k),
            created,
            favorite: false,
            named,
            bytes: 0,
            media,
        });
    }
}

fn read_folder(folder: &Path, found: &mut Vec<MedalClip>) {
    let clips_dir = folder.join("Clips");
    let Ok(games) = fs::read_dir(&clips_dir) else {
        return;
    };
    for g in games.flatten() {
        let gpath = g.path();
        if !gpath.is_dir() {
            continue;
        }
        let game_name = g.file_name().to_string_lossy().into_owned();
        let Ok(files) = fs::read_dir(&gpath) else {
            continue;
        };
        for f in files.flatten() {
            let fp = f.path();
            if !fp
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("mp4"))
            {
                continue;
            }
            if tombstoned(&fp) {
                continue;
            }
            let created = fs::metadata(&fp)
                .and_then(|m| m.modified())
                .map(clock::system_time_to_unix_ms)
                .unwrap_or(0);
            let title = format!(
                "{game_name} {}",
                chrono::Local::now().format("%Y-%m-%d %H-%M-%S")
            );
            found.push(MedalClip {
                path: fp,
                thumb: None,
                title: Some(title),
                game: Some(game_name.clone()),
                id: None,
                created,
                favorite: false,
                named: false,
                bytes: 0,
                media: MediaInfo::default(),
            });
        }
    }
}

fn needs_compress(ffmpeg_exe: &Path, c: &mut MedalClip) -> bool {
    if c.media.height <= 0 || c.media.duration <= 0.0 || c.media.codec.is_empty() {
        let m = Ffmpeg::probe(ffmpeg_exe, &c.path);
        if m.height > 0 {
            c.media = m;
        }
    }
    c.media.duration > 0.0 && (c.media.height > 720 || c.media.codec == "h264")
}

/// Imports Medal clips into LiteClip, optionally moving originals and compressing unnamed clips to 720p HEVC.
#[allow(clippy::too_many_arguments)]
pub fn import_clips(
    cfg: &Config,
    ffmpeg_exe: &Path,
    enc: Option<&Encoder>,
    library: &Library,
    clips: &[MedalClip],
    move_files: bool,
    compress: bool,
    cancel_flag: &AtomicBool,
    progress: &dyn Fn(i32, &str),
) -> MedalImportResult {
    let mut res = MedalImportResult::default();
    if let Err(e) = fs::create_dir_all(&cfg.clips_folder) {
        res.error = Some(e.to_string());
        res.skipped = clips.len();
        return res;
    }

    // Clean any leftover temp compress files.
    if let Ok(rd) = fs::read_dir(&cfg.clips_folder) {
        for entry in rd.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with(".medal-") && name.ends_with(".mp4") {
                let _ = fs::remove_file(entry.path());
            }
        }
    }

    let do_compress = compress && enc.is_some();
    let mut order: Vec<(MedalClip, bool)> = Vec::with_capacity(clips.len());
    for c in clips {
        let shrink = do_compress && !c.named;
        if !shrink {
            order.push((c.clone(), false));
        }
    }
    for c in clips {
        let shrink = do_compress && !c.named;
        if shrink {
            order.push((c.clone(), true));
        }
    }

    let work_of = |c: &MedalClip, shrink: bool| -> f64 {
        if shrink { c.media.duration.max(1.0) } else { 0.2 }
    };
    let total_work: f64 = order
        .iter()
        .map(|(c, sh)| work_of(c, *sh))
        .sum::<f64>()
        .max(1.0);
    let mut done_work = 0.0f64;
    let mut squeeze_left: f64 = order
        .iter()
        .filter(|(_, sh)| *sh)
        .map(|(c, _)| c.media.duration.max(1.0))
        .sum();
    let mut squeeze_done = 0.0f64;
    let mut squeeze_ms = 0.0f64;

    let total_count = order.len();
    for (i, (mut c, shrink)) in order.into_iter().enumerate() {
        if cancel_flag.load(Ordering::Relaxed) {
            break;
        }
        let mut what = format!(
            "{} clip {} of {}",
            if shrink {
                "Compressing"
            } else if move_files {
                "Moving"
            } else {
                "Copying"
            },
            i + 1,
            total_count
        );
        if shrink && squeeze_done > 60.0 {
            let mins = squeeze_ms / squeeze_done * squeeze_left / 60_000.0;
            if mins < 1.5 {
                what.push_str(" · about a minute left");
            } else {
                what.push_str(&format!(" · about {} min left", mins.round() as i64));
            }
        }

        let before = done_work;
        let share_w = work_of(&c, shrink);
        progress(((before * 100.0 / total_work) as i32).clamp(0, 100), &what);
        let timer = Instant::now();
        let mut dest: Option<PathBuf> = None;
        let mut in_place = false;

        let step_result: anyhow::Result<()> = (|| {
            if !c.path.is_file() {
                res.skipped += 1;
                return Ok(());
            }
            let raw_title = c
                .title
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(String::from)
                .unwrap_or_else(|| {
                    c.path
                        .file_stem()
                        .map(|s| s.to_string_lossy().into_owned())
                        .unwrap_or_else(|| "Video".into())
                });
            let name = safe_name(&raw_title.replace('/', "-").replace(':', "."));
            let mut final_media: Option<MediaInfo> = None;

            if shrink && needs_compress(ffmpeg_exe, &mut c) {
                let tmp = cfg.clips_folder.join(format!(
                    ".medal-{}.mp4",
                    &Uuid::new_v4().simple().to_string()[..8]
                ));
                let source = Ffmpeg::probe(ffmpeg_exe, &c.path);
                let q = (cfg.quality_720 + 3).min(40);
                let vargs = enc.unwrap().hevc_args(q, false);
                let other: Vec<String> = vec![
                    "-map".into(),
                    "0:v:0".into(),
                    "-map".into(),
                    "0:a?".into(),
                    "-c:a".into(),
                    "copy".into(),
                    "-map_metadata".into(),
                    "0".into(),
                ];
                let step_cb = |f: f64| {
                    progress(
                        (((before + f * share_w) * 100.0 / total_work) as i32).clamp(0, 100),
                        &what,
                    );
                };
                match share::encode(
                    ffmpeg_exe,
                    enc,
                    &[],
                    &c.path,
                    720,
                    Some(&vargs),
                    &other,
                    &tmp,
                    c.media.duration,
                    &step_cb,
                    Some(cancel_flag),
                ) {
                    Ok(()) => {
                        let out_m = Ffmpeg::probe(ffmpeg_exe, &tmp);
                        let whole = out_m.duration > 0.0
                            && (out_m.duration - source.duration).abs()
                                <= (source.duration * 0.02).max(1.0)
                            && out_m.audio.len() == source.audio.len();
                        let src_sz = fs::metadata(&c.path).map_or(0, |m| m.len());
                        let now_sz = fs::metadata(&tmp).map_or(0, |m| m.len());
                        if whole && now_sz > 0 && now_sz < src_sz * 9 / 10 {
                            let d = reserve_name(&cfg.clips_folder, &name)?;
                            let _ = fs::remove_file(&d);
                            fs::rename(&tmp, &d)?;
                            dest = Some(d);
                            in_place = true;
                            res.saved_bytes += src_sz.saturating_sub(now_sz);
                            res.compressed += 1;
                            let new_h = c.media.height.min(720);
                            let new_w = if c.media.height > 0 {
                                (((c.media.width as f64) * (new_h as f64)
                                    / (c.media.height as f64)
                                    / 2.0)
                                    .round() as i32)
                                    * 2
                            } else {
                                0
                            };
                            final_media = Some(MediaInfo {
                                duration: c.media.duration,
                                codec: "hevc".into(),
                                width: new_w,
                                height: new_h,
                                audio: out_m.audio,
                                fps: out_m.fps,
                            });
                            if move_files {
                                let _ = fs::remove_file(&c.path);
                            }
                        }
                    }
                    Err(e) if e.to_string() == "cancelled" => {
                        let _ = fs::remove_file(&tmp);
                        return Err(e);
                    }
                    Err(e) => {
                        tracing::warn!("Medal compress {}: {} (importing as-is)", c.path.display(), e);
                    }
                }
                if tmp.exists() {
                    let _ = fs::remove_file(&tmp);
                }
            }

            if !in_place {
                let d = reserve_name(&cfg.clips_folder, &name)?;
                let _ = fs::remove_file(&d);
                if move_files && fs::rename(&c.path, &d).is_ok() {
                    dest = Some(d);
                    in_place = true;
                } else {
                    fs::copy(&c.path, &d)?;
                    dest = Some(d);
                    in_place = true;
                    if move_files {
                        let _ = fs::remove_file(&c.path);
                    }
                }
            }

            if let Some(ref d) = dest {
                let mut info = ClipInfo {
                    source: "medal".into(),
                    game: c.game.clone(),
                    created: c.created,
                    favorite: c.favorite,
                    medal_id: c.id.clone(),
                    ..Default::default()
                };
                library.set_known_details(
                    &mut info,
                    d,
                    final_media.as_ref().unwrap_or(&c.media),
                    c.thumb.as_deref(),
                );
                library.add(cfg, d, info, false);
                res.imported += 1;
                library.save(cfg);
            }
            Ok(())
        })();

        if let Err(e) = step_result {
            if !in_place && let Some(ref d) = dest {
                let _ = fs::remove_file(d);
            }
            if e.to_string() == "cancelled" {
                break;
            }
            res.skipped += 1;
            tracing::warn!("Medal import {}: {}", c.path.display(), e);
        }

        done_work += share_w;
        if shrink {
            squeeze_done += share_w;
            squeeze_left -= share_w;
            squeeze_ms += timer.elapsed().as_secs_f64() * 1000.0;
        }
    }

    library.save(cfg);
    res.cancelled = cancel_flag.load(Ordering::Relaxed);
    res
}
