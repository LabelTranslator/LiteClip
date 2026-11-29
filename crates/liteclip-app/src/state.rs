use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, Instant};

use egui::{ColorImage, TextureHandle, TextureOptions};
use liteclip_core::{
    ClipEntry, ClipPlayer, Config, Ffmpeg, Library, MedalClip, MedalImportResult, PlayerSource,
    ShareLink, TimelineData, TrackMix, TrackMixState, VideoFrame, clock, medal, share, updater,
    win32,
};
use liteclip_net::{
    SquadClient, UploadClipParams, VoiceEngine, VoiceSettings, WsHandle, WsIncoming,
};
use liteclip_protocol::{
    AuthResponse, ChannelKind, ChatMessage, ClientEvent, ClipComment, CreateAlbumRequest,
    CreateChannelRequest, CreateSquadRequest, DmConversation, FriendEntry, FriendStatus,
    HealthResponse, LoginRequest, ReactionSummary, RegisterRequest, SendMessageRequest,
    ServerEvent, Squad, SquadClip, SquadDetail, UpdateProfileRequest, UserPublic, VoiceRoomState,
};

use crate::recorder::RecorderController;
use crate::theme::Theme;
use crate::tray::{HotkeyController, TrayController};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NavTab {
    Clips,
    Favorites,
    Friends,
    Squads,
    Settings,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SquadSection {
    Clips,
    Channel,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SortMode {
    Newest,
    Oldest,
    Name,
    Largest,
    Longest,
}

impl SortMode {
    pub fn label(self) -> &'static str {
        match self {
            Self::Newest => "Newest",
            Self::Oldest => "Oldest",
            Self::Name => "Name (A-Z)",
            Self::Largest => "Largest",
            Self::Longest => "Longest",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToastKind {
    Info,
    Success,
    Error,
}

#[derive(Debug, Clone)]
pub struct Toast {
    pub message: String,
    pub kind: ToastKind,
    pub expires_at: Instant,
}

pub enum AppEvent {
    Toast(String, ToastKind),
    ClipsRefreshed(Vec<ClipEntry>, u64),
    ClipSaved(Result<(PathBuf, String), String>),
    TimelineReady(String, Result<TimelineData, String>),
    BusyProgress(String, f32),
    BusyDone,
    FfmpegReady(Result<PathBuf, String>),
    UpdateChecked(Result<updater::UpdateOutcome, String>, bool),
    DiscordCopyReady(Result<PathBuf, String>),
    ShareLinkReady(String, Result<ShareLink, String>),
    TrimDone(Result<String, String>),
    ImportDone(Result<usize, String>),
    MedalScanned(Vec<MedalClip>, Option<PathBuf>),
    MedalProgress(i32, String),
    MedalDone(Result<MedalImportResult, String>),
    ImageDecoded(String, Result<ColorImage, String>),

    // Server / Squads / Chat / Voice
    ServerHealth(Result<HealthResponse, String>),
    AuthSuccess(AuthResponse),
    AuthError(String),
    MeLoaded(Result<UserPublic, String>),
    SquadsLoaded(Result<Vec<Squad>, String>),
    SquadDetailLoaded(Result<SquadDetail, String>),
    SquadClipsLoaded(String, Result<Vec<SquadClip>, String>),
    ClipUploaded(Result<SquadClip, String>),
    ClipCommentsLoaded(String, Result<Vec<ClipComment>, String>),
    ClipReactionsUpdated(String, Vec<ReactionSummary>),
    DmsLoaded(Result<Vec<DmConversation>, String>),
    FriendsLoaded(Result<Vec<FriendEntry>, String>),
    UserSearchLoaded(String, Result<Vec<UserPublic>, String>),
    DmOpenedAndCall(Result<(DmConversation, bool), String>),
    ChannelMessagesLoaded(String, Result<Vec<ChatMessage>, String>),
    MessageSent(Result<ChatMessage, String>),
    WsMessage(WsIncoming),
}

struct LocalDecodeJob {
    key: String,
    path: PathBuf,
    tx: Sender<AppEvent>,
    ctx: egui::Context,
}

/// Bounded LRU-ish GPU texture cache for thumbnails, filmstrips, and remote previews.
/// Uses a single dedicated decode worker thread and a strict in-flight cap so libraries
/// with thousands of clips stay at minimal RAM and zero thread spikes.
pub struct TextureCache {
    textures: HashMap<String, TextureHandle>,
    order: VecDeque<String>,
    pending: HashSet<String>,
    failed: HashSet<String>,
    max_entries: usize,
    worker_tx: Sender<LocalDecodeJob>,
}

impl TextureCache {
    pub fn new(max_entries: usize) -> Self {
        let (worker_tx, worker_rx) = mpsc::channel::<LocalDecodeJob>();
        let _ = std::thread::Builder::new()
            .name("liteclip-thumbs".into())
            .spawn(move || {
                while let Ok(job) = worker_rx.recv() {
                    let res = decode_local_image(&job.path);
                    if job.tx.send(AppEvent::ImageDecoded(job.key, res)).is_err() {
                        break;
                    }
                    job.ctx.request_repaint();
                }
            });
        Self {
            textures: HashMap::new(),
            order: VecDeque::new(),
            pending: HashSet::new(),
            failed: HashSet::new(),
            max_entries,
            worker_tx,
        }
    }

    pub fn clear(&mut self) {
        self.textures.clear();
        self.order.clear();
        self.pending.clear();
        self.failed.clear();
    }

    pub fn get_or_load_local(
        &mut self,
        path: &Path,
        tx: &Sender<AppEvent>,
        ctx: &egui::Context,
    ) -> Option<&TextureHandle> {
        let key = format!("file:{}", path.display());
        if self.textures.contains_key(&key) {
            return self.textures.get(&key);
        }
        if !self.pending.contains(&key)
            && !self.failed.contains(&key)
            && self.pending.len() < 16
        {
            self.pending.insert(key.clone());
            let _ = self.worker_tx.send(LocalDecodeJob {
                key,
                path: path.to_path_buf(),
                tx: tx.clone(),
                ctx: ctx.clone(),
            });
        }
        None
    }

    pub fn get_or_load_remote(
        &mut self,
        url: &str,
        token: Option<String>,
        tx: &Sender<AppEvent>,
        rt: &tokio::runtime::Handle,
        ctx: &egui::Context,
    ) -> Option<&TextureHandle> {
        let key = format!("url:{url}");
        if self.textures.contains_key(&key) {
            return self.textures.get(&key);
        }
        if !self.pending.contains(&key)
            && !self.failed.contains(&key)
            && self.pending.len() < 16
        {
            self.pending.insert(key.clone());
            let url = url.to_string();
            let tx = tx.clone();
            let ctx = ctx.clone();
            let k = key.clone();
            rt.spawn(async move {
                let res = fetch_and_decode_remote(&url, token.as_deref()).await;
                let _ = tx.send(AppEvent::ImageDecoded(k, res));
                ctx.request_repaint();
            });
        }
        None
    }

    pub fn insert_decoded(
        &mut self,
        ctx: &egui::Context,
        key: String,
        res: Result<ColorImage, String>,
    ) {
        self.pending.remove(&key);
        match res {
            Ok(img) => {
                let tex = ctx.load_texture(&key, img, TextureOptions::LINEAR);
                if self.textures.insert(key.clone(), tex).is_none() {
                    self.order.push_back(key);
                }
                while self.order.len() > self.max_entries {
                    if let Some(old) = self.order.pop_front() {
                        self.textures.remove(&old);
                    }
                }
            }
            Err(_) => {
                self.failed.insert(key);
            }
        }
    }
}

fn decode_image_bytes(bytes: &[u8]) -> Result<ColorImage, String> {
    let img = image::load_from_memory(bytes).map_err(|e| e.to_string())?;
    let rgba = img.to_rgba8();
    let size = [rgba.width() as usize, rgba.height() as usize];
    Ok(ColorImage::from_rgba_unmultiplied(size, rgba.as_raw()))
}

fn decode_local_image(path: &Path) -> Result<ColorImage, String> {
    let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
    decode_image_bytes(&bytes)
}

async fn fetch_and_decode_remote(url: &str, token: Option<&str>) -> Result<ColorImage, String> {
    static HTTP: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();
    let client = HTTP.get_or_init(|| {
        reqwest::Client::builder()
            .timeout(Duration::from_secs(15))
            .build()
            .expect("thumbnail http client")
    });
    let mut req = client.get(url);
    if let Some(tok) = token
        && !tok.is_empty()
    {
        req = req.bearer_auth(tok);
    }
    let resp = req.send().await.map_err(|e| e.to_string())?;
    if !resp.status().is_success() {
        return Err(format!("HTTP {}", resp.status()));
    }
    let bytes = resp.bytes().await.map_err(|e| e.to_string())?;
    tokio::task::spawn_blocking(move || decode_image_bytes(&bytes))
        .await
        .map_err(|e| e.to_string())?
}

#[derive(Default)]
pub struct MedalModalState {
    pub open: bool,
    pub scanning: bool,
    pub folder: Option<PathBuf>,
    pub clips: Vec<MedalClip>,
    pub move_files: bool,
    pub compress: bool,
    pub running: bool,
    pub progress: i32,
    pub status_text: String,
    pub cancel: Arc<AtomicBool>,
    pub result: Option<MedalImportResult>,
}

#[derive(Default)]
pub struct PostClipModalState {
    pub open: bool,
    pub local_clip_id: String,
    pub title: String,
    pub description: String,
    pub game: String,
    pub squad_id: String,
    pub album_id: Option<String>,
    pub post_channel_id: Option<String>,
    pub trim_start: f64,
    pub trim_end: f64,
    pub uploading: bool,
    pub progress: f32,
    pub stage: String,
}

pub struct LiteClipApp {
    pub cfg: Config,
    pub settings_draft: Config,
    pub theme: Theme,
    pub ffmpeg_exe: Option<PathBuf>,
    pub rt: tokio::runtime::Runtime,

    pub tx: Sender<AppEvent>,
    pub rx: Receiver<AppEvent>,

    pub library: Arc<Library>,
    pub recorder: RecorderController,
    pub tray: TrayController,
    pub hotkeys: HotkeyController,

    pub client: SquadClient,
    pub ws_handle: Option<WsHandle>,
    pub ws_connected: bool,
    pub voice: Arc<VoiceEngine>,

    // Navigation & local clips
    pub nav: NavTab,
    pub clips: Vec<ClipEntry>,
    pub used_bytes: u64,
    pub search: String,
    pub sort: SortMode,
    pub tex_cache: TextureCache,

    // Clip Editor & Player
    pub selected_clip_id: Option<String>,
    pub timeline: Option<TimelineData>,
    pub timeline_loading: bool,
    pub track_mix: Vec<TrackMix>,
    pub trim_start: f64,
    pub trim_end: f64,
    pub rename_buf: String,
    pub renaming: bool,
    pub fullscreen_player: bool,
    pub master_volume: f32,
    pub player: Arc<ClipPlayer>,
    pub video_tex: Option<TextureHandle>,
    pub last_video_pts: f64,

    // Background job banner & toasts
    pub busy_label: Option<String>,
    pub busy_progress: f32,
    pub toasts: Vec<Toast>,

    // Medal import modal
    pub medal_modal: MedalModalState,

    // Squads & Albums
    pub server_health: Option<Result<HealthResponse, String>>,
    pub me: Option<UserPublic>,
    pub auth_register_mode: bool,
    pub auth_username: String,
    pub auth_display_name: String,
    pub auth_password: String,
    pub auth_busy: bool,
    pub auth_error: Option<String>,
    pub auth_show_advanced_server: bool,

    // Friends & Username Discovery
    pub friends: Vec<FriendEntry>,
    pub add_friend_input: String,
    pub user_search_results: Vec<UserPublic>,
    pub last_user_search: String,
    pub invite_member_open: bool,
    pub invite_member_username: String,

    pub squads: Vec<Squad>,
    pub active_squad_id: Option<String>,
    pub squad_section: SquadSection,
    pub squad_details: HashMap<String, SquadDetail>,
    pub active_album_id: Option<String>,
    pub squad_clips: HashMap<String, Vec<SquadClip>>,
    pub squad_search: String,

    pub viewing_squad_clip: Option<SquadClip>,
    pub squad_clip_comments: Vec<ClipComment>,
    pub comment_draft: String,
    pub squad_player: Arc<ClipPlayer>,
    pub squad_video_tex: Option<TextureHandle>,
    pub squad_last_pts: f64,

    pub create_squad_open: bool,
    pub new_squad_name: String,
    pub join_squad_open: bool,
    pub join_invite_code: String,
    pub create_album_open: bool,
    pub new_album_name: String,
    pub new_album_desc: String,
    pub post_clip_modal: PostClipModalState,

    // Chat & Voice
    pub active_channel_id: Option<String>,
    pub active_channel_is_dm: bool,
    pub dms: Vec<DmConversation>,
    pub messages_by_channel: HashMap<String, Vec<ChatMessage>>,
    pub chat_draft: String,
    pub typing_users: HashMap<String, Vec<(String, Instant)>>,
    pub create_channel_open: bool,
    pub new_channel_name: String,
    pub new_channel_kind: ChannelKind,
    pub new_dm_open: bool,
    pub new_dm_username: String,
    pub clip_picker_open: bool,
    pub voice_rooms: HashMap<String, VoiceRoomState>,
    pub active_voice_channel_name: Option<String>,
    pub input_devices: Vec<String>,
    pub output_devices: Vec<String>,

    // Lifecycle & diagnostics
    pub hidden_to_tray: bool,
    pub should_exit: bool,
    pub last_tick_1s: Instant,
    pub last_update_check: Instant,
    pub update_checking: bool,
    pub ram_mb: f64,
    pub ptt_vk: u32,
}

impl LiteClipApp {
    pub fn new(start_minimized: bool, just_updated: bool) -> Self {
        updater::cleanup_old_binaries();
        let cfg = Config::load();
        let theme = Theme::from_accent(&cfg.accent);
        let ffmpeg_exe = Ffmpeg::find(&cfg);
        share::clean_old();

        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(3)
            .enable_all()
            .build()
            .expect("build tokio runtime");

        let (tx, rx) = mpsc::channel();

        let library = Arc::new(Library::new());
        library.set_ffmpeg(ffmpeg_exe.clone());
        {
            let tx_lib = tx.clone();
            let lib_clone = Arc::clone(&library);
            let cfg_clone = cfg.clone();
            library.set_on_clip_updated(move |_| {
                let clips = lib_clone.list(&cfg_clone);
                let used = lib_clone.auto_deletable_bytes(&cfg_clone);
                let _ = tx_lib.send(AppEvent::ClipsRefreshed(clips, used));
            });
        }

        let mut recorder = RecorderController::new(cfg.buffer_seconds() + 15);
        recorder.start(&cfg, ffmpeg_exe.as_ref());

        // Wire VoiceEngine's decoded remote speaker frames directly into RecorderController's
        // per-friend VoiceTrackRecorder so every saved clip automatically gets isolated
        // "Voice: <Friend>" tracks!
        let voice_tracks = recorder.voice_tracks();
        let voice_settings = VoiceSettings {
            noise_suppression: cfg.voice_noise_suppression,
            vad_threshold_db: cfg.voice_vad_threshold_db,
            push_to_talk: cfg.voice_push_to_talk,
            ptt_active: false,
            muted: false,
            deafened: false,
            input_device: (!cfg.voice_input_device.is_empty())
                .then(|| cfg.voice_input_device.clone()),
            output_device: (!cfg.voice_output_device.is_empty())
                .then(|| cfg.voice_output_device.clone()),
            master_volume: cfg.voice_output_volume,
        };
        let voice = Arc::new(VoiceEngine::with_settings(
            voice_settings,
            Arc::new(clock::now),
            Some(Arc::new(move |speaker: &str, pcm: &[i16], qpc_now: i64| {
                voice_tracks.push_speaker_pcm(speaker, pcm, qpc_now);
            })),
        ));

        let tray = TrayController::new(&cfg, false);
        let (hotkeys, hk_errs) = HotkeyController::new(&cfg.hotkeys);

        let token = (!cfg.auth_token.is_empty()).then(|| cfg.auth_token.clone());
        let client = SquadClient::new(cfg.server_url.clone(), token);

        let clips = library.list(&cfg);
        let used_bytes = library.auto_deletable_bytes(&cfg);

        let ptt_vk = win32::parse_hotkey(&cfg.voice_ptt_key)
            .map(|(_, vk)| vk)
            .unwrap_or(0);

        let mut app = Self {
            settings_draft: cfg.clone(),
            cfg,
            theme,
            ffmpeg_exe,
            rt,
            tx,
            rx,
            library,
            recorder,
            tray,
            hotkeys,
            client,
            ws_handle: None,
            ws_connected: false,
            voice,
            nav: NavTab::Clips,
            clips,
            used_bytes,
            search: String::new(),
            sort: SortMode::Newest,
            tex_cache: TextureCache::new(96),
            selected_clip_id: None,
            timeline: None,
            timeline_loading: false,
            track_mix: Vec::new(),
            trim_start: 0.0,
            trim_end: 0.0,
            rename_buf: String::new(),
            renaming: false,
            fullscreen_player: false,
            master_volume: 1.0,
            player: Arc::new(ClipPlayer::new()),
            video_tex: None,
            last_video_pts: -1.0,
            busy_label: None,
            busy_progress: 0.0,
            toasts: Vec::new(),
            medal_modal: MedalModalState {
                compress: true,
                move_files: false,
                ..Default::default()
            },
            server_health: None,
            me: None,
            auth_register_mode: false,
            auth_username: String::new(),
            auth_display_name: String::new(),
            auth_password: String::new(),
            auth_busy: false,
            auth_error: None,
            auth_show_advanced_server: false,
            friends: Vec::new(),
            add_friend_input: String::new(),
            user_search_results: Vec::new(),
            last_user_search: String::new(),
            invite_member_open: false,
            invite_member_username: String::new(),
            squads: Vec::new(),
            active_squad_id: None,
            squad_section: SquadSection::Clips,
            squad_details: HashMap::new(),
            active_album_id: None,
            squad_clips: HashMap::new(),
            squad_search: String::new(),
            viewing_squad_clip: None,
            squad_clip_comments: Vec::new(),
            comment_draft: String::new(),
            squad_player: Arc::new(ClipPlayer::new()),
            squad_video_tex: None,
            squad_last_pts: -1.0,
            create_squad_open: false,
            new_squad_name: String::new(),
            join_squad_open: false,
            join_invite_code: String::new(),
            create_album_open: false,
            new_album_name: String::new(),
            new_album_desc: String::new(),
            post_clip_modal: PostClipModalState::default(),
            active_channel_id: None,
            active_channel_is_dm: false,
            dms: Vec::new(),
            messages_by_channel: HashMap::new(),
            chat_draft: String::new(),
            typing_users: HashMap::new(),
            create_channel_open: false,
            new_channel_name: String::new(),
            new_channel_kind: ChannelKind::Text,
            new_dm_open: false,
            new_dm_username: String::new(),
            clip_picker_open: false,
            voice_rooms: HashMap::new(),
            active_voice_channel_name: None,
            input_devices: VoiceEngine::list_input_devices(),
            output_devices: VoiceEngine::list_output_devices(),
            hidden_to_tray: start_minimized,
            should_exit: false,
            last_tick_1s: Instant::now(),
            last_update_check: Instant::now(),
            update_checking: false,
            ram_mb: win32::process_memory_mb(),
            ptt_vk,
        };

        for err in hk_errs {
            app.push_toast(err, ToastKind::Error);
        }
        if just_updated {
            app.push_toast(
                format!("Updated to LiteClip v{}!", updater::APP_VERSION),
                ToastKind::Success,
            );
        }
        if app.ffmpeg_exe.is_none() {
            app.start_auto_ffmpeg_download();
        }
        if updater::is_installed_copy() {
            app.spawn_update_check(false, Duration::from_secs(4));
        }

        // Probe server health & auto-authenticate if token is saved.
        app.check_server_health();
        if !app.cfg.auth_token.is_empty() {
            app.bootstrap_authenticated_session();
        } else if !app.cfg.username.is_empty() {
            app.auth_username = app.cfg.username.clone();
        }

        app
    }

    pub fn start_auto_ffmpeg_download(&mut self) {
        self.busy_label = Some("Downloading video engine (first launch only)...".into());
        self.busy_progress = 0.01;
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let tx_p = tx.clone();
            let res = Ffmpeg::download_bundled(&move |label, frac| {
                let _ = tx_p.send(AppEvent::BusyProgress(label.to_string(), frac));
            })
            .map_err(|e| e.to_string());
            let _ = tx.send(AppEvent::FfmpegReady(res));
        });
    }

    pub fn spawn_update_check(&mut self, manual: bool, delay: Duration) {
        if self.update_checking {
            return;
        }
        self.update_checking = true;
        self.last_update_check = Instant::now();
        let tx = self.tx.clone();
        let can_apply = updater::is_installed_copy();
        std::thread::spawn(move || {
            if !delay.is_zero() {
                std::thread::sleep(delay);
            }
            let res = if can_apply {
                let tx_p = tx.clone();
                updater::check_and_apply_update(Some(&move |label, frac| {
                    let _ = tx_p.send(AppEvent::BusyProgress(label.to_string(), frac));
                }))
                .map_err(|e| e.to_string())
            } else {
                match updater::check_latest_release() {
                    Ok(Some(info)) => Err(format!(
                        "LiteClip v{} is available (running dev copy; install LiteClip.exe to auto-update)",
                        info.version
                    )),
                    Ok(None) => Ok(updater::UpdateOutcome::UpToDate),
                    Err(e) => Err(e.to_string()),
                }
            };
            let _ = tx.send(AppEvent::UpdateChecked(res, manual));
        });
    }

    pub fn check_for_updates_now(&mut self) {
        self.push_toast("Checking GitHub for updates...", ToastKind::Info);
        self.spawn_update_check(true, Duration::ZERO);
    }

    pub fn push_toast(&mut self, msg: impl Into<String>, kind: ToastKind) {
        self.toasts.push(Toast {
            message: msg.into(),
            kind,
            expires_at: Instant::now() + Duration::from_secs(4),
        });
        if self.toasts.len() > 5 {
            self.toasts.remove(0);
        }
    }

    pub fn refresh_clips(&mut self) {
        let lib = Arc::clone(&self.library);
        let cfg = self.cfg.clone();
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let clips = lib.list(&cfg);
            let used = lib.auto_deletable_bytes(&cfg);
            let _ = tx.send(AppEvent::ClipsRefreshed(clips, used));
        });
    }

    pub fn trigger_save_hotkey(&mut self, idx: usize) {
        let Some(k) = self.cfg.hotkeys.get(idx).cloned() else {
            return;
        };
        let tx = self.tx.clone();
        self.recorder.save_clip(
            self.cfg.clone(),
            self.ffmpeg_exe.clone(),
            Arc::clone(&self.library),
            k.full,
            k.seconds,
            move |res| {
                let _ = tx.send(AppEvent::ClipSaved(res));
            },
        );
    }

    pub fn open_local_clip(&mut self, clip_id: String) {
        self.close_local_clip();
        let Some(entry) = self.clips.iter().find(|c| c.id == clip_id).cloned() else {
            return;
        };
        if !entry.path.is_file() {
            self.push_toast(
                format!("Clip file not found on disk: {}", entry.path.display()),
                ToastKind::Error,
            );
            return;
        }
        self.selected_clip_id = Some(clip_id.clone());
        self.rename_buf = entry.title.clone();
        self.renaming = false;
        self.fullscreen_player = false;
        self.trim_start = 0.0;
        self.trim_end = entry.duration.max(0.0);
        self.track_mix = entry.mix.clone().unwrap_or_default();
        self.timeline = None;
        self.timeline_loading = true;

        if let Some(exe) = self.ffmpeg_exe.clone() {
            if let Err(e) = self.player.open(
                exe.clone(),
                PlayerSource::LocalFile(entry.path.clone()),
                Vec::new(),
            ) {
                self.push_toast(format!("Could not play clip: {e}"), ToastKind::Error);
            } else {
                self.player.set_master_volume(self.master_volume);
                self.player.play();
            }

            let cfg = self.cfg.clone();
            let lib = Arc::clone(&self.library);
            let tx = self.tx.clone();
            let id = clip_id;
            std::thread::spawn(move || {
                let res = lib
                    .ensure_timeline(&cfg, &exe, &id)
                    .map_err(|e| e.to_string());
                let _ = tx.send(AppEvent::TimelineReady(id, res));
            });
        } else {
            self.timeline_loading = false;
            self.push_toast(
                "FFmpeg is still initializing — playback will work once ready.",
                ToastKind::Info,
            );
        }
    }

    pub fn close_local_clip(&mut self) {
        self.player.close();
        self.video_tex = None;
        self.last_video_pts = -1.0;
        self.selected_clip_id = None;
        self.timeline = None;
        self.timeline_loading = false;
        self.renaming = false;
        self.fullscreen_player = false;
    }

    pub fn open_squad_clip(&mut self, clip: SquadClip) {
        self.close_squad_clip();
        let clip_id = clip.id.clone();
        let stream_url = self.client.absolute_url(&clip.stream_url);
        let stream_with_tok = if let Some(tok) = self.client.token() {
            if stream_url.contains('?') {
                format!("{stream_url}&token={tok}")
            } else {
                format!("{stream_url}?token={tok}")
            }
        } else {
            stream_url
        };

        self.viewing_squad_clip = Some(clip);
        self.squad_clip_comments.clear();
        self.comment_draft.clear();

        if let Some(ref exe) = self.ffmpeg_exe {
            let _ = self.squad_player.open(
                exe.clone(),
                PlayerSource::RemoteUrl(stream_with_tok),
                Vec::new(),
            );
            self.squad_player.set_master_volume(self.master_volume);
            self.squad_player.play();
        }

        let client = self.client.clone();
        let tx = self.tx.clone();
        let cid = clip_id;
        self.rt.spawn(async move {
            let res = client.list_comments(&cid).await.map_err(|e| e.to_string());
            let _ = tx.send(AppEvent::ClipCommentsLoaded(cid, res));
        });
    }

    pub fn close_squad_clip(&mut self) {
        self.squad_player.close();
        self.squad_video_tex = None;
        self.squad_last_pts = -1.0;
        self.viewing_squad_clip = None;
        self.squad_clip_comments.clear();
    }

    pub fn sync_video_texture(&mut self, ctx: &egui::Context) {
        if self.selected_clip_id.is_some()
            && let Some(frame) = self.player.latest_frame()
        {
            update_frame_texture(
                ctx,
                "local-video-frame",
                &frame,
                &mut self.video_tex,
                &mut self.last_video_pts,
            );
        }
        if self.viewing_squad_clip.is_some()
            && let Some(frame) = self.squad_player.latest_frame()
        {
            update_frame_texture(
                ctx,
                "squad-video-frame",
                &frame,
                &mut self.squad_video_tex,
                &mut self.squad_last_pts,
            );
        }
    }

    pub fn check_server_health(&self) {
        let client = self.client.clone();
        let tx = self.tx.clone();
        self.rt.spawn(async move {
            let res = client.health().await.map_err(|e| e.to_string());
            let _ = tx.send(AppEvent::ServerHealth(res));
        });
    }

    pub fn submit_auth(&mut self) {
        if self.auth_busy {
            return;
        }
        let username = self.auth_username.trim().to_string();
        let display_name = self.auth_display_name.trim().to_string();
        let password = self.auth_password.clone();

        if username.len() < 2 {
            self.auth_error = Some("Username must be at least 2 characters.".into());
            return;
        }
        if password.len() < 4 {
            self.auth_error = Some("Password must be at least 4 characters.".into());
            return;
        }

        self.auth_busy = true;
        self.auth_error = None;
        self.client.set_base_url(self.cfg.server_url.clone());

        let client = self.client.clone();
        let tx = self.tx.clone();
        let register = self.auth_register_mode;
        let accent = self.cfg.accent.clone();

        self.rt.spawn(async move {
            let res = if register {
                client
                    .register(RegisterRequest {
                        username,
                        display_name: (!display_name.is_empty()).then_some(display_name),
                        password,
                        avatar_color: Some(accent),
                    })
                    .await
            } else {
                client
                    .login(LoginRequest { username, password })
                    .await
            };
            match res {
                Ok(auth) => {
                    let _ = tx.send(AppEvent::AuthSuccess(auth));
                }
                Err(e) => {
                    let _ = tx.send(AppEvent::AuthError(crate::theme::humanize_error(
                        &e.to_string(),
                    )));
                }
            }
        });
    }

    pub fn logout(&mut self) {
        self.leave_voice();
        if let Some(ws) = self.ws_handle.take() {
            ws.close();
        }
        self.ws_connected = false;
        self.me = None;
        self.squads.clear();
        self.squad_details.clear();
        self.squad_clips.clear();
        self.dms.clear();
        self.friends.clear();
        self.user_search_results.clear();
        self.messages_by_channel.clear();
        self.voice_rooms.clear();
        self.active_squad_id = None;
        self.active_channel_id = None;
        self.client.set_token(None);
        self.cfg.auth_token.clear();
        self.settings_draft.auth_token.clear();
        let _ = self.cfg.save();
        self.push_toast("Signed out", ToastKind::Info);
    }

    pub fn bootstrap_authenticated_session(&mut self) {
        let client = self.client.clone();
        let tx = self.tx.clone();
        self.rt.spawn(async move {
            let me = client.me().await.map_err(|e| e.to_string());
            let _ = tx.send(AppEvent::MeLoaded(me));
        });
        self.connect_websocket();
        self.reload_squads_and_dms();
    }

    pub fn connect_websocket(&mut self) {
        if let Some(old) = self.ws_handle.take() {
            old.close();
        }
        if self.client.token().is_none() {
            return;
        }
        let client = self.client.clone();
        let tx = self.tx.clone();
        let voice = Arc::clone(&self.voice);
        let res = self.rt.block_on(async { client.connect_ws() });
        match res {
            Ok((handle, mut ws_rx)) => {
                self.ws_handle = Some(handle);
                self.rt.spawn(async move {
                    while let Some(msg) = ws_rx.recv().await {
                        match msg {
                            WsIncoming::VoiceBinary(bytes) => {
                                voice.feed_ws_voice_packet(&bytes);
                            }
                            other => {
                                if tx.send(AppEvent::WsMessage(other)).is_err() {
                                    break;
                                }
                            }
                        }
                    }
                });
            }
            Err(e) => {
                tracing::warn!("WebSocket connect error: {e}");
            }
        }
    }

    pub fn reload_squads_and_dms(&self) {
        let client = self.client.clone();
        let tx = self.tx.clone();
        self.rt.spawn(async move {
            let squads = client.list_squads().await.map_err(|e| e.to_string());
            let _ = tx.send(AppEvent::SquadsLoaded(squads));
            let dms = client.list_dms().await.map_err(|e| e.to_string());
            let _ = tx.send(AppEvent::DmsLoaded(dms));
            let friends = client.list_friends().await.map_err(|e| e.to_string());
            let _ = tx.send(AppEvent::FriendsLoaded(friends));
        });
    }

    pub fn reload_friends(&self) {
        let client = self.client.clone();
        let tx = self.tx.clone();
        self.rt.spawn(async move {
            let friends = client.list_friends().await.map_err(|e| e.to_string());
            let _ = tx.send(AppEvent::FriendsLoaded(friends));
        });
    }

    pub fn search_users(&self, query: String) {
        let client = self.client.clone();
        let tx = self.tx.clone();
        self.rt.spawn(async move {
            let res = client.search_users(&query).await.map_err(|e| e.to_string());
            let _ = tx.send(AppEvent::UserSearchLoaded(query, res));
        });
    }

    pub fn send_friend_request(&self, username: String) {
        let client = self.client.clone();
        let tx = self.tx.clone();
        self.rt.spawn(async move {
            match client.send_friend_request(&username).await {
                Ok(entry) => {
                    let msg = if entry.status == FriendStatus::Accepted {
                        format!("You and {} are now friends!", entry.user.display_name)
                    } else {
                        format!("Friend request sent to @{}!", entry.user.username)
                    };
                    let _ = tx.send(AppEvent::Toast(msg, ToastKind::Success));
                    if let Ok(list) = client.list_friends().await {
                        let _ = tx.send(AppEvent::FriendsLoaded(Ok(list)));
                    }
                }
                Err(e) => {
                    let _ = tx.send(AppEvent::Toast(e.to_string(), ToastKind::Error));
                }
            }
        });
    }

    pub fn accept_friend(&self, user_id: String) {
        let client = self.client.clone();
        let tx = self.tx.clone();
        self.rt.spawn(async move {
            match client.accept_friend(&user_id).await {
                Ok(entry) => {
                    let _ = tx.send(AppEvent::Toast(
                        format!("Added {} as a friend!", entry.user.display_name),
                        ToastKind::Success,
                    ));
                    if let Ok(list) = client.list_friends().await {
                        let _ = tx.send(AppEvent::FriendsLoaded(Ok(list)));
                    }
                }
                Err(e) => {
                    let _ = tx.send(AppEvent::Toast(e.to_string(), ToastKind::Error));
                }
            }
        });
    }

    pub fn remove_friend(&self, user_id: String) {
        let client = self.client.clone();
        let tx = self.tx.clone();
        self.rt.spawn(async move {
            match client.remove_friend(&user_id).await {
                Ok(()) => {
                    let _ = tx.send(AppEvent::Toast("Updated friends list".into(), ToastKind::Info));
                    if let Ok(list) = client.list_friends().await {
                        let _ = tx.send(AppEvent::FriendsLoaded(Ok(list)));
                    }
                }
                Err(e) => {
                    let _ = tx.send(AppEvent::Toast(e.to_string(), ToastKind::Error));
                }
            }
        });
    }

    pub fn open_dm_with_friend(&self, username: String, start_voice_call: bool) {
        let client = self.client.clone();
        let tx = self.tx.clone();
        self.rt.spawn(async move {
            match client.create_dm(&username).await {
                Ok(dm) => {
                    if let Ok(dms) = client.list_dms().await {
                        let _ = tx.send(AppEvent::DmsLoaded(Ok(dms)));
                    }
                    let _ = tx.send(AppEvent::DmOpenedAndCall(Ok((dm, start_voice_call))));
                }
                Err(e) => {
                    let _ = tx.send(AppEvent::DmOpenedAndCall(Err(e.to_string())));
                }
            }
        });
    }

    pub fn add_member_to_squad(&self, squad_id: String, username: String) {
        let client = self.client.clone();
        let tx = self.tx.clone();
        self.rt.spawn(async move {
            match client
                .add_squad_member_by_username(&squad_id, &username)
                .await
            {
                Ok(detail) => {
                    let sname = detail.squad.name.clone();
                    let _ = tx.send(AppEvent::SquadDetailLoaded(Ok(detail)));
                    let _ = tx.send(AppEvent::Toast(
                        format!("Added @{username} to {sname}!"),
                        ToastKind::Success,
                    ));
                }
                Err(e) => {
                    let _ = tx.send(AppEvent::Toast(e.to_string(), ToastKind::Error));
                }
            }
        });
    }

    pub fn select_squad(&mut self, squad_id: String) {
        self.active_squad_id = Some(squad_id.clone());
        self.active_album_id = None;
        let client = self.client.clone();
        let tx = self.tx.clone();
        let sid = squad_id.clone();
        self.rt.spawn(async move {
            let detail = client.get_squad(&sid).await.map_err(|e| e.to_string());
            let _ = tx.send(AppEvent::SquadDetailLoaded(detail));
            let clips = client
                .list_clips(&sid, None, None)
                .await
                .map_err(|e| e.to_string());
            let _ = tx.send(AppEvent::SquadClipsLoaded(sid, clips));
        });
    }

    pub fn reload_squad_clips(&self, squad_id: &str) {
        let client = self.client.clone();
        let tx = self.tx.clone();
        let sid = squad_id.to_string();
        let album_id = self.active_album_id.clone();
        let q = (!self.squad_search.trim().is_empty()).then(|| self.squad_search.trim().to_string());
        self.rt.spawn(async move {
            let clips = client
                .list_clips(&sid, album_id.as_deref(), q.as_deref())
                .await
                .map_err(|e| e.to_string());
            let _ = tx.send(AppEvent::SquadClipsLoaded(sid, clips));
        });
    }

    pub fn select_channel(&mut self, channel_id: String, is_dm: bool) {
        self.active_channel_id = Some(channel_id.clone());
        self.active_channel_is_dm = is_dm;
        self.squad_section = SquadSection::Channel;
        let client = self.client.clone();
        let tx = self.tx.clone();
        self.rt.spawn(async move {
            let res = client
                .list_messages(&channel_id, None, Some(80))
                .await
                .map_err(|e| e.to_string());
            let _ = tx.send(AppEvent::ChannelMessagesLoaded(channel_id, res));
        });
    }

    pub fn join_voice_channel(&mut self, channel_id: String, channel_name: String) {
        let Some(ref ws) = self.ws_handle else {
            self.push_toast("Connect to your Squad server first.", ToastKind::Error);
            return;
        };
        let st = self.voice.status();
        self.active_voice_channel_name = Some(channel_name);
        if let Err(e) = ws.send_event(ClientEvent::JoinVoice {
            channel_id,
            muted: st.muted,
            deafened: st.deafened,
        }) {
            self.push_toast(format!("Voice join failed: {e}"), ToastKind::Error);
        }
    }

    pub fn leave_voice(&mut self) {
        self.voice.leave_room();
        self.active_voice_channel_name = None;
        if let Some(ref ws) = self.ws_handle {
            let _ = ws.send_event(ClientEvent::LeaveVoice);
        }
    }

    pub fn toggle_voice_mute(&mut self) {
        let next = !self.voice.status().muted;
        self.voice.set_muted(next);
        if let Some(ref ws) = self.ws_handle {
            let st = self.voice.status();
            let _ = ws.send_event(ClientEvent::UpdateVoiceState {
                muted: st.muted,
                deafened: st.deafened,
                speaking: st.local_speaking,
            });
        }
    }

    pub fn toggle_voice_deafen(&mut self) {
        let next = !self.voice.status().deafened;
        self.voice.set_deafened(next);
        if let Some(ref ws) = self.ws_handle {
            let st = self.voice.status();
            let _ = ws.send_event(ClientEvent::UpdateVoiceState {
                muted: st.muted,
                deafened: st.deafened,
                speaking: st.local_speaking,
            });
        }
    }

    pub fn open_post_clip_modal(&mut self, entry: &ClipEntry, trim_start: f64, trim_end: f64) {
        if self.me.is_none() {
            self.nav = NavTab::Squads;
            self.push_toast("Sign in to your Squad server to post clips.", ToastKind::Info);
            return;
        }
        let default_squad = self
            .active_squad_id
            .clone()
            .or_else(|| self.squads.first().map(|s| s.id.clone()))
            .unwrap_or_default();
        if default_squad.is_empty() {
            self.nav = NavTab::Squads;
            self.push_toast("Create or join a Squad first.", ToastKind::Info);
            return;
        }
        let default_channel = self.squad_details.get(&default_squad).and_then(|d| {
            d.channels
                .iter()
                .find(|c| c.kind == ChannelKind::Text)
                .map(|c| c.id.clone())
        });
        self.post_clip_modal = PostClipModalState {
            open: true,
            local_clip_id: entry.id.clone(),
            title: entry.title.clone(),
            description: String::new(),
            game: entry.game.clone().unwrap_or_default(),
            squad_id: default_squad,
            album_id: None,
            post_channel_id: default_channel,
            trim_start,
            trim_end,
            uploading: false,
            progress: 0.0,
            stage: String::new(),
        };
    }

    pub fn start_post_clip_upload(&mut self) {
        let m = &mut self.post_clip_modal;
        if m.uploading || m.squad_id.is_empty() {
            return;
        }
        let Some(entry) = self
            .clips
            .iter()
            .find(|c| c.id == m.local_clip_id)
            .cloned()
        else {
            self.push_toast("Clip not found.", ToastKind::Error);
            return;
        };
        let Some(exe) = self.ffmpeg_exe.clone() else {
            self.push_toast("FFmpeg is required to prepare clip.", ToastKind::Error);
            return;
        };
        m.uploading = true;
        m.progress = 0.0;
        m.stage = "Preparing video...".into();

        let cfg = self.cfg.clone();
        let enc = self.recorder.encoder(&cfg, Some(&exe));
        let info = self.library.info(&cfg, &entry.id).ok();
        let client = self.client.clone();
        let tx = self.tx.clone();
        let squad_id = m.squad_id.clone();
        let album_id = m.album_id.clone();
        let post_channel_id = m.post_channel_id.clone();
        let title = if m.title.trim().is_empty() {
            entry.title.clone()
        } else {
            m.title.trim().to_string()
        };
        let description = m.description.trim().to_string();
        let game = (!m.game.trim().is_empty()).then(|| m.game.trim().to_string());
        let trim_start = m.trim_start;
        let trim_end = m.trim_end;

        self.rt.spawn(async move {
            let tx_prep = tx.clone();
            let clip_path = entry.path.clone();
            let exe_prep = exe.clone();
            let prep = tokio::task::spawn_blocking(move || {
                let (use_s, use_e) = if trim_end - trim_start >= 0.5
                    && (trim_start > 0.1 || (entry.duration > 0.0 && trim_end < entry.duration - 0.1))
                {
                    (trim_start, trim_end)
                } else {
                    (0.0, 0.0)
                };
                share::prepare_for_squad(
                    &exe_prep,
                    enc.as_ref(),
                    &clip_path,
                    info.as_ref(),
                    use_s,
                    use_e,
                    &move |p| {
                        let _ = tx_prep.send(AppEvent::BusyProgress(
                            "Preparing clip for Squad...".into(),
                            (p as f32 * 0.45).clamp(0.0, 0.45),
                        ));
                    },
                )
            })
            .await;

            let (upload_path, is_temp) = match prep {
                Ok(Ok(pair)) => pair,
                Ok(Err(e)) => {
                    let _ = tx.send(AppEvent::ClipUploaded(Err(e.to_string())));
                    return;
                }
                Err(e) => {
                    let _ = tx.send(AppEvent::ClipUploaded(Err(e.to_string())));
                    return;
                }
            };

            let probed = {
                let p = upload_path.clone();
                let e = exe.clone();
                tokio::task::spawn_blocking(move || Ffmpeg::probe(&e, &p))
                    .await
                    .unwrap_or_default()
            };

            let tx_up = tx.clone();
            let params = UploadClipParams {
                file_path: upload_path.clone(),
                thumb_path: entry.thumb_path.clone().filter(|p| p.exists()),
                title,
                description,
                game,
                duration: if probed.duration > 0.0 {
                    probed.duration
                } else {
                    entry.duration
                },
                width: if probed.width > 0 {
                    probed.width
                } else {
                    entry.width
                },
                height: if probed.height > 0 {
                    probed.height
                } else {
                    entry.height
                },
                album_id,
                post_channel_id,
            };

            let res = client
                .upload_clip(
                    &squad_id,
                    params,
                    Some(Arc::new(move |sent, total| {
                        let frac = if total > 0 {
                            sent as f32 / total as f32
                        } else {
                            0.0
                        };
                        let _ = tx_up.send(AppEvent::BusyProgress(
                            "Uploading to Squad...".into(),
                            0.45 + frac * 0.55,
                        ));
                    })),
                )
                .await
                .map_err(|e| e.to_string());

            if is_temp {
                let _ = std::fs::remove_file(&upload_path);
            }
            let _ = tx.send(AppEvent::BusyDone);
            let _ = tx.send(AppEvent::ClipUploaded(res));
        });
    }

    pub fn apply_settings_draft(&mut self, ctx: &egui::Context) {
        let mut draft = self.settings_draft.clone();
        if draft.hotkeys.is_empty() {
            self.push_toast("Keep at least one clip hotkey.", ToastKind::Error);
            return;
        }
        let need_restart_capture = draft.fps != self.cfg.fps
            || draft.mic != self.cfg.mic
            || draft.discord != self.cfg.discord
            || draft.quality != self.cfg.quality
            || draft.quality_720 != self.cfg.quality_720
            || draft.buffer_seconds() > self.cfg.buffer_seconds();

        let keys_changed = draft
            .hotkeys
            .iter()
            .map(|k| k.key.as_str())
            .collect::<Vec<_>>()
            != self
                .cfg
                .hotkeys
                .iter()
                .map(|k| k.key.as_str())
                .collect::<Vec<_>>();

        let server_changed = draft.server_url.trim() != self.cfg.server_url.trim();
        let clips_folder_changed = draft.clips_folder != self.cfg.clips_folder;

        if clips_folder_changed && let Err(e) = std::fs::create_dir_all(&draft.clips_folder) {
            self.push_toast(format!("Can't use clips folder: {e}"), ToastKind::Error);
            return;
        }

        if keys_changed {
            let errs = self.hotkeys.register_all(&draft.hotkeys);
            for e in errs {
                self.push_toast(e, ToastKind::Error);
            }
        }

        if !Config::is_color(&draft.accent) {
            draft.accent = self.cfg.accent.clone();
        }
        if draft.start_with_windows != self.cfg.start_with_windows
            && let Ok(exe) = std::env::current_exe()
        {
            let _ = win32::set_autostart(draft.start_with_windows, &exe);
        }

        // Apply voice settings live immediately
        self.voice
            .set_noise_suppression(draft.voice_noise_suppression);
        self.voice.set_vad_threshold(draft.voice_vad_threshold_db);
        self.voice.set_push_to_talk(draft.voice_push_to_talk);
        self.voice.set_master_volume(draft.voice_output_volume);
        self.voice.set_input_device(
            (!draft.voice_input_device.is_empty()).then(|| draft.voice_input_device.clone()),
        );
        self.voice.set_output_device(
            (!draft.voice_output_device.is_empty()).then(|| draft.voice_output_device.clone()),
        );
        self.ptt_vk = win32::parse_hotkey(&draft.voice_ptt_key)
            .map(|(_, vk)| vk)
            .unwrap_or(0);

        self.cfg = draft.clone();
        self.settings_draft = draft;
        if let Err(e) = self.cfg.save() {
            self.push_toast(format!("Settings save error: {e}"), ToastKind::Error);
        } else {
            self.push_toast("Settings saved", ToastKind::Success);
        }

        self.theme = Theme::from_accent(&self.cfg.accent);
        self.theme.apply(ctx);
        let status_txt = self.recorder.status_text(&self.cfg, self.ffmpeg_exe.as_ref());
        self.tray
            .rebuild(&self.cfg, self.recorder.is_paused(), &status_txt);

        if need_restart_capture && !self.recorder.is_paused() {
            self.recorder.start(&self.cfg, self.ffmpeg_exe.as_ref());
        }
        if clips_folder_changed {
            self.refresh_clips();
        }
        if let Some(ref me) = self.me
            && !me.avatar_color.eq_ignore_ascii_case(&self.cfg.accent)
        {
            self.update_profile(me.display_name.clone(), self.cfg.accent.clone());
        }
        if server_changed {
            self.client.set_base_url(self.cfg.server_url.clone());
            self.check_server_health();
            if !self.cfg.auth_token.is_empty() {
                self.bootstrap_authenticated_session();
            }
        }
    }

    pub fn poll_background_events(&mut self, ctx: &egui::Context) {
        // 1. Poll global hotkeys & tray actions
        for hk_idx in self.hotkeys.poll_triggered() {
            self.trigger_save_hotkey(hk_idx);
        }
        let tray_actions = self.tray.poll_actions();
        for action in tray_actions {
            match action {
                crate::tray::TrayAction::OpenWindow => {
                    self.hidden_to_tray = false;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
                    ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                }
                crate::tray::TrayAction::OpenSettings => {
                    self.nav = NavTab::Settings;
                    self.hidden_to_tray = false;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
                    ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                }
                crate::tray::TrayAction::TogglePause => {
                    let next = !self.recorder.is_paused();
                    self.recorder
                        .set_paused(next, &self.cfg, self.ffmpeg_exe.as_ref());
                    let txt = self
                        .recorder
                        .status_text(&self.cfg, self.ffmpeg_exe.as_ref());
                    self.tray.update_status(&self.cfg, next, &txt);
                }
                crate::tray::TrayAction::SaveHotkey(idx) => {
                    self.trigger_save_hotkey(idx);
                }
                crate::tray::TrayAction::Exit => {
                    self.should_exit = true;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            }
        }

        // 1b. Unhide & focus if a second LiteClip launch asked us to show the window
        if win32::poll_show_window_event() {
            self.hidden_to_tray = false;
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
            ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
        }

        // 2. Poll Push-to-Talk key globally if enabled
        if self.cfg.voice_push_to_talk && self.ptt_vk != 0 {
            let down = win32::is_vk_down(self.ptt_vk);
            self.voice.set_ptt_active(down);
        }

        // 3. Periodic 1s tick: stall check, tray status, RAM monitor, prune expired toasts & typing
        if self.last_tick_1s.elapsed() >= Duration::from_secs(1) {
            self.last_tick_1s = Instant::now();
            self.recorder.check_stall();
            let txt = self
                .recorder
                .status_text(&self.cfg, self.ffmpeg_exe.as_ref());
            self.tray
                .update_status(&self.cfg, self.recorder.is_paused(), &txt);
            self.ram_mb = win32::process_memory_mb();
            let now = Instant::now();
            self.toasts.retain(|t| t.expires_at > now);
            for list in self.typing_users.values_mut() {
                list.retain(|(_, exp)| *exp > now);
            }
            // Background auto-update check every 4 hours when installed (never interrupts an active voice call)
            if updater::is_installed_copy()
                && !self.update_checking
                && !self.voice.status().connected
                && self.last_update_check.elapsed() >= Duration::from_secs(4 * 3600)
            {
                self.spawn_update_check(false, Duration::ZERO);
            }
        }

        // 4. Drain AppEvent channel
        let mut events = Vec::new();
        while let Ok(ev) = self.rx.try_recv() {
            events.push(ev);
        }
        for ev in events {
            self.handle_event(ctx, ev);
        }
    }

    fn handle_event(&mut self, ctx: &egui::Context, ev: AppEvent) {
        match ev {
            AppEvent::Toast(msg, kind) => self.push_toast(msg, kind),
            AppEvent::ClipsRefreshed(clips, used) => {
                self.clips = clips;
                self.used_bytes = used;
            }
            AppEvent::ClipSaved(res) => match res {
                Ok((_, label)) => {
                    self.push_toast(format!("Clip saved ({label})"), ToastKind::Success);
                    self.refresh_clips();
                }
                Err(e) => self.push_toast(e, ToastKind::Error),
            },
            AppEvent::TimelineReady(clip_id, res) => {
                if self.selected_clip_id.as_deref() == Some(clip_id.as_str()) {
                    self.timeline_loading = false;
                    match res {
                        Ok(tl) => {
                            // Initialize TrackMix entries for all editable tracks & reopen player with live multi-track stems!
                            let kinds: Vec<&str> =
                                tl.tracks.iter().map(|t| t.kind.as_str()).collect();
                            let (editable, _) = liteclip_core::editable_track_indices(&kinds);
                            let mut mix_states = Vec::new();
                            let mut ui_mix = Vec::new();
                            for idx in editable {
                                let saved = self.track_mix.iter().find(|m| m.track == idx as i32);
                                let muted = saved.map_or(false, |m| m.muted);
                                let volume = saved.map_or(1.0, |m| m.volume);
                                ui_mix.push(TrackMix {
                                    track: idx as i32,
                                    muted,
                                    volume,
                                });
                                let stem_path =
                                    tl.tracks.get(idx).and_then(|t| t.stem_path.clone());
                                mix_states.push(TrackMixState {
                                    track_index: idx,
                                    stem_path,
                                    muted,
                                    volume: volume as f32,
                                });
                            }
                            self.track_mix = ui_mix;
                            if mix_states.len() >= 2
                                && let Some(ref exe) = self.ffmpeg_exe
                                && let Some(entry) =
                                    self.clips.iter().find(|c| c.id == clip_id).cloned()
                            {
                                let pos = self.player.position_secs();
                                let was_playing = self.player.is_playing();
                                let _ = self.player.open(
                                    exe.clone(),
                                    PlayerSource::LocalFile(entry.path),
                                    mix_states,
                                );
                                self.player.set_master_volume(self.master_volume);
                                if pos > 0.2 {
                                    self.player.seek(pos);
                                }
                                if was_playing {
                                    self.player.play();
                                }
                            }
                            self.timeline = Some(tl);
                        }
                        Err(e) => self.push_toast(format!("Timeline: {e}"), ToastKind::Error),
                    }
                }
            }
            AppEvent::BusyProgress(label, frac) => {
                self.busy_label = Some(label.clone());
                self.busy_progress = frac;
                if self.post_clip_modal.uploading {
                    self.post_clip_modal.stage = label;
                    self.post_clip_modal.progress = frac;
                }
            }
            AppEvent::BusyDone => {
                self.busy_label = None;
                self.busy_progress = 0.0;
            }
            AppEvent::FfmpegReady(res) => {
                self.busy_label = None;
                self.busy_progress = 0.0;
                match res {
                    Ok(exe) => {
                        self.ffmpeg_exe = Some(exe.clone());
                        self.library.set_ffmpeg(Some(exe.clone()));
                        self.recorder.start(&self.cfg, Some(&exe));
                        self.refresh_clips();
                        self.push_toast(
                            "Video engine ready — background clipping active!",
                            ToastKind::Success,
                        );
                    }
                    Err(e) => {
                        self.push_toast(
                            format!("Video engine setup failed: {e}"),
                            ToastKind::Error,
                        );
                    }
                }
            }
            AppEvent::UpdateChecked(res, manual) => {
                self.update_checking = false;
                self.busy_label = None;
                self.busy_progress = 0.0;
                match res {
                    Ok(updater::UpdateOutcome::Updated { version, exe_path }) => {
                        if !manual && self.voice.status().connected {
                            self.push_toast(
                                format!("LiteClip v{version} downloaded — applies on next restart"),
                                ToastKind::Info,
                            );
                            return;
                        }
                        self.push_toast(
                            format!("Updated to LiteClip v{version} — restarting..."),
                            ToastKind::Success,
                        );
                        self.shutdown();
                        let mut cmd = std::process::Command::new(&exe_path);
                        cmd.arg("--updated");
                        if self.hidden_to_tray {
                            cmd.arg("--minimized");
                        }
                        if let Err(e) = cmd.spawn() {
                            self.push_toast(
                                format!("Updated to v{version} (restart manually: {e})"),
                                ToastKind::Info,
                            );
                        } else {
                            self.should_exit = true;
                            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                        }
                    }
                    Ok(updater::UpdateOutcome::UpToDate) => {
                        if manual {
                            self.push_toast(
                                format!("You're up to date (LiteClip v{})", updater::APP_VERSION),
                                ToastKind::Success,
                            );
                        }
                    }
                    Err(e) => {
                        if manual {
                            self.push_toast(format!("Update check: {e}"), ToastKind::Error);
                        } else {
                            tracing::debug!("Auto-update check skipped: {e}");
                        }
                    }
                }
            }
            AppEvent::DiscordCopyReady(res) => {
                self.busy_label = None;
                match res {
                    Ok(path) => match win32::copy_file_to_clipboard(&path) {
                        Ok(()) => self.push_toast(
                            "Copied for Discord — press Ctrl+V to paste!",
                            ToastKind::Success,
                        ),
                        Err(e) => self.push_toast(format!("Clipboard: {e}"), ToastKind::Error),
                    },
                    Err(e) => self.push_toast(e, ToastKind::Error),
                }
            }
            AppEvent::ShareLinkReady(clip_id, res) => {
                self.busy_label = None;
                match res {
                    Ok(link) => {
                        let _ = self.library.set_link(
                            &self.cfg,
                            &clip_id,
                            link.url.clone(),
                            link.expires,
                        );
                        let _ = win32::copy_text_to_clipboard(&link.url);
                        self.push_toast(
                            format!("Link copied: {}", link.url),
                            ToastKind::Success,
                        );
                        self.refresh_clips();
                    }
                    Err(e) => self.push_toast(e, ToastKind::Error),
                }
            }
            AppEvent::TrimDone(res) => {
                self.busy_label = None;
                match res {
                    Ok(new_id) => {
                        self.push_toast("Clip trimmed!", ToastKind::Success);
                        self.refresh_clips();
                        self.open_local_clip(new_id);
                    }
                    Err(e) => self.push_toast(format!("Trim failed: {e}"), ToastKind::Error),
                }
            }
            AppEvent::ImportDone(res) => {
                self.busy_label = None;
                match res {
                    Ok(n) => {
                        self.push_toast(format!("Imported {n} clip(s)"), ToastKind::Success);
                        self.refresh_clips();
                    }
                    Err(e) => self.push_toast(format!("Import: {e}"), ToastKind::Error),
                }
            }
            AppEvent::MedalScanned(clips, folder) => {
                self.medal_modal.scanning = false;
                self.medal_modal.clips = clips;
                self.medal_modal.folder = folder;
            }
            AppEvent::MedalProgress(pct, text) => {
                self.medal_modal.progress = pct;
                self.medal_modal.status_text = text;
            }
            AppEvent::MedalDone(res) => {
                self.medal_modal.running = false;
                match res {
                    Ok(r) => {
                        self.push_toast(
                            format!("Imported {} Medal clip(s)", r.imported),
                            ToastKind::Success,
                        );
                        self.medal_modal.result = Some(r);
                        self.refresh_clips();
                    }
                    Err(e) => self.push_toast(format!("Medal import: {e}"), ToastKind::Error),
                }
            }
            AppEvent::ImageDecoded(key, res) => {
                self.tex_cache.insert_decoded(ctx, key, res);
            }
            AppEvent::ServerHealth(res) => {
                self.server_health = Some(res);
            }
            AppEvent::AuthSuccess(auth) => {
                self.auth_busy = false;
                self.auth_error = None;
                self.auth_password.clear();
                self.client.set_token(Some(auth.token.clone()));
                self.cfg.auth_token = auth.token;
                self.cfg.username = auth.user.username.clone();
                self.settings_draft.auth_token = self.cfg.auth_token.clone();
                self.settings_draft.username = self.cfg.username.clone();
                let _ = self.cfg.save();
                self.push_toast(
                    format!("Signed in as {}", auth.user.display_name),
                    ToastKind::Success,
                );
                self.me = Some(auth.user);
                self.connect_websocket();
                self.reload_squads_and_dms();
            }
            AppEvent::AuthError(err) => {
                self.auth_busy = false;
                self.auth_error = Some(err);
            }
            AppEvent::MeLoaded(res) => match res {
                Ok(user) => self.me = Some(user),
                Err(e) => {
                    tracing::warn!("Saved token rejected: {e}");
                    if e.contains("401") {
                        self.cfg.auth_token.clear();
                        self.client.set_token(None);
                    }
                }
            },
            AppEvent::SquadsLoaded(res) => match res {
                Ok(squads) => {
                    self.squads = squads;
                    if self.active_squad_id.is_none()
                        && let Some(first) = self.squads.first()
                    {
                        self.select_squad(first.id.clone());
                    } else if let Some(sid) = self.active_squad_id.clone() {
                        self.select_squad(sid);
                    }
                }
                Err(e) => self.push_toast(format!("Squads: {e}"), ToastKind::Error),
            },
            AppEvent::SquadDetailLoaded(res) => match res {
                Ok(detail) => {
                    let sid = detail.squad.id.clone();
                    for vs in &detail.voice_states {
                        self.voice_rooms.insert(vs.channel_id.clone(), vs.clone());
                    }
                    if self.active_channel_id.is_none()
                        && let Some(ch) = detail.channels.iter().find(|c| c.kind == ChannelKind::Text)
                    {
                        let cid = ch.id.clone();
                        self.active_channel_id = Some(cid.clone());
                        self.active_channel_is_dm = false;
                        let client = self.client.clone();
                        let tx = self.tx.clone();
                        self.rt.spawn(async move {
                            let res = client
                                .list_messages(&cid, None, Some(80))
                                .await
                                .map_err(|e| e.to_string());
                            let _ = tx.send(AppEvent::ChannelMessagesLoaded(cid, res));
                        });
                    }
                    if !self.squads.iter().any(|s| s.id == sid) {
                        self.squads.push(detail.squad.clone());
                    }
                    self.squad_details.insert(sid, detail);
                }
                Err(e) => self.push_toast(format!("Squad detail: {e}"), ToastKind::Error),
            },
            AppEvent::SquadClipsLoaded(sid, res) => match res {
                Ok(clips) => {
                    self.squad_clips.insert(sid, clips);
                }
                Err(e) => self.push_toast(format!("Squad clips: {e}"), ToastKind::Error),
            },
            AppEvent::ClipUploaded(res) => {
                self.post_clip_modal.uploading = false;
                match res {
                    Ok(clip) => {
                        self.post_clip_modal.open = false;
                        self.push_toast(
                            format!("Posted \"{}\" to Squad!", clip.title),
                            ToastKind::Success,
                        );
                        let sid = clip.squad_id.clone();
                        self.squad_clips.entry(sid.clone()).or_default().insert(0, clip);
                        self.select_squad(sid);
                    }
                    Err(e) => self.push_toast(format!("Upload failed: {e}"), ToastKind::Error),
                }
            }
            AppEvent::ClipCommentsLoaded(cid, res) => {
                if self.viewing_squad_clip.as_ref().map(|c| c.id.as_str()) == Some(cid.as_str())
                    && let Ok(comments) = res
                {
                    self.squad_clip_comments = comments;
                }
            }
            AppEvent::ClipReactionsUpdated(cid, reactions) => {
                if let Some(ref mut vc) = self.viewing_squad_clip
                    && vc.id == cid
                {
                    vc.reactions = reactions.clone();
                }
                for list in self.squad_clips.values_mut() {
                    for c in list.iter_mut() {
                        if c.id == cid {
                            c.reactions = reactions.clone();
                        }
                    }
                }
            }
            AppEvent::DmsLoaded(res) => {
                if let Ok(dms) = res {
                    self.dms = dms;
                }
            }
            AppEvent::FriendsLoaded(res) => {
                if let Ok(friends) = res {
                    self.friends = friends;
                }
            }
            AppEvent::UserSearchLoaded(q, res) => {
                if q == self.last_user_search
                    && let Ok(users) = res
                {
                    self.user_search_results = users;
                }
            }
            AppEvent::DmOpenedAndCall(res) => match res {
                Ok((dm, start_call)) => {
                    self.nav = NavTab::Squads;
                    let peer_name = dm.peer.display_name.clone();
                    let cid = dm.channel_id.clone();
                    self.select_channel(cid.clone(), true);
                    if start_call {
                        self.join_voice_channel(cid, format!("Call · {peer_name}"));
                    }
                }
                Err(e) => self.push_toast(e, ToastKind::Error),
            },
            AppEvent::ChannelMessagesLoaded(cid, res) => {
                if let Ok(msgs) = res {
                    self.messages_by_channel.insert(cid, msgs);
                }
            }
            AppEvent::MessageSent(res) => {
                if let Err(e) = res {
                    self.push_toast(format!("Message failed: {e}"), ToastKind::Error);
                }
            }
            AppEvent::WsMessage(ws_ev) => self.handle_ws_incoming(ws_ev),
        }
    }

    fn handle_ws_incoming(&mut self, msg: WsIncoming) {
        match msg {
            WsIncoming::Connected => {
                self.ws_connected = true;
            }
            WsIncoming::Disconnected(_) => {
                self.ws_connected = false;
            }
            WsIncoming::VoiceBinary(bytes) => {
                self.voice.feed_ws_voice_packet(&bytes);
            }
            WsIncoming::Event(ev) => match ev {
                ServerEvent::Authenticated { .. } => {
                    self.ws_connected = true;
                }
                ServerEvent::MessageCreated { message } => {
                    let list = self
                        .messages_by_channel
                        .entry(message.channel_id.clone())
                        .or_default();
                    if !list.iter().any(|m| m.id == message.id) {
                        list.push(message);
                    }
                }
                ServerEvent::Typing {
                    channel_id,
                    display_name,
                    ..
                } => {
                    let list = self.typing_users.entry(channel_id).or_default();
                    list.retain(|(n, _)| n != &display_name);
                    list.push((display_name, Instant::now() + Duration::from_secs(3)));
                }
                ServerEvent::ClipPosted { squad_id, clip } => {
                    let list = self.squad_clips.entry(squad_id).or_default();
                    if !list.iter().any(|c| c.id == clip.id) {
                        list.insert(0, clip);
                    }
                }
                ServerEvent::AlbumUpdated { squad_id, album } => {
                    if let Some(detail) = self.squad_details.get_mut(&squad_id) {
                        if let Some(existing) = detail.albums.iter_mut().find(|a| a.id == album.id)
                        {
                            *existing = album;
                        } else {
                            detail.albums.push(album);
                        }
                    }
                }
                ServerEvent::PresenceUpdated { user_id, online } => {
                    for detail in self.squad_details.values_mut() {
                        for m in &mut detail.members {
                            if m.user.id == user_id {
                                m.user.online = online;
                            }
                        }
                    }
                    for dm in &mut self.dms {
                        if dm.peer.id == user_id {
                            dm.peer.online = online;
                        }
                    }
                    for f in &mut self.friends {
                        if f.user.id == user_id {
                            f.user.online = online;
                        }
                    }
                }
                ServerEvent::FriendUpdated { entry } => {
                    if entry.status == FriendStatus::PendingIncoming {
                        self.push_toast(
                            format!("Friend request from @{}!", entry.user.username),
                            ToastKind::Info,
                        );
                    } else if entry.status == FriendStatus::Accepted {
                        let existed_accepted = self
                            .friends
                            .iter()
                            .any(|f| f.user.id == entry.user.id && f.status == FriendStatus::Accepted);
                        if !existed_accepted {
                            self.push_toast(
                                format!("You and {} are now friends!", entry.user.display_name),
                                ToastKind::Success,
                            );
                        }
                    }
                    if let Some(existing) =
                        self.friends.iter_mut().find(|f| f.user.id == entry.user.id)
                    {
                        *existing = entry;
                    } else {
                        self.friends.push(entry);
                    }
                }
                ServerEvent::FriendRemoved { user_id } => {
                    self.friends.retain(|f| f.user.id != user_id);
                }
                ServerEvent::SquadInvited { squad, invited_by } => {
                    let sname = squad.name.clone();
                    let sid = squad.id.clone();
                    if !self.squads.iter().any(|s| s.id == sid) {
                        self.squads.push(squad);
                    }
                    self.push_toast(
                        format!("{invited_by} added you to Squad \"{sname}\"!"),
                        ToastKind::Success,
                    );
                    self.select_squad(sid);
                }
                ServerEvent::VoiceJoined {
                    channel_id,
                    speaker_id,
                    udp_token,
                    udp_voice_port,
                    participants,
                } => {
                    self.voice_rooms.insert(
                        channel_id.clone(),
                        VoiceRoomState {
                            channel_id: channel_id.clone(),
                            squad_id: self.active_squad_id.clone(),
                            participants: participants.clone(),
                        },
                    );
                    if let Some(ws) = self.ws_handle.clone() {
                        self.voice.join_room(
                            self.client.base_url(),
                            udp_voice_port,
                            channel_id,
                            speaker_id,
                            udp_token,
                            participants,
                            ws,
                        );
                        self.push_toast(
                            "Joined voice call — per-person clip tracks active!",
                            ToastKind::Success,
                        );
                    }
                }
                ServerEvent::VoiceStateSnapshot { rooms } => {
                    self.voice_rooms.clear();
                    for r in rooms {
                        self.voice_rooms.insert(r.channel_id.clone(), r);
                    }
                }
                ServerEvent::VoiceUserJoined {
                    channel_id,
                    participant,
                } => {
                    let entry = self
                        .voice_rooms
                        .entry(channel_id.clone())
                        .or_insert_with(|| VoiceRoomState {
                            channel_id: channel_id.clone(),
                            squad_id: None,
                            participants: Vec::new(),
                        });
                    entry
                        .participants
                        .retain(|p| p.user_id != participant.user_id);
                    entry.participants.push(participant.clone());
                    if self.voice.status().channel_id.as_deref() == Some(channel_id.as_str()) {
                        self.voice.peer_joined(participant);
                    }
                }
                ServerEvent::VoiceUserLeft {
                    channel_id,
                    user_id,
                    speaker_id,
                } => {
                    if let Some(room) = self.voice_rooms.get_mut(&channel_id) {
                        room.participants.retain(|p| p.user_id != user_id);
                    }
                    if self.voice.status().channel_id.as_deref() == Some(channel_id.as_str()) {
                        self.voice.peer_left(&user_id, speaker_id);
                    }
                }
                ServerEvent::VoiceUserUpdated {
                    channel_id,
                    participant,
                } => {
                    if let Some(room) = self.voice_rooms.get_mut(&channel_id) {
                        if let Some(p) = room
                            .participants
                            .iter_mut()
                            .find(|p| p.user_id == participant.user_id)
                        {
                            *p = participant.clone();
                        }
                    }
                    if self.voice.status().channel_id.as_deref() == Some(channel_id.as_str()) {
                        self.voice.peer_updated(participant);
                    }
                }
                ServerEvent::Error { message } => {
                    self.push_toast(message, ToastKind::Error);
                }
                ServerEvent::Pong { .. } => {}
            },
        }
    }

    pub fn send_chat_message(
        &mut self,
        channel_id: String,
        content: String,
        clip_id: Option<String>,
        attachment_id: Option<String>,
    ) {
        if content.trim().is_empty() && clip_id.is_none() && attachment_id.is_none() {
            return;
        }
        let client = self.client.clone();
        let tx = self.tx.clone();
        self.rt.spawn(async move {
            let res = client
                .send_message(
                    &channel_id,
                    SendMessageRequest {
                        content,
                        clip_id,
                        attachment_id,
                    },
                )
                .await
                .map_err(|e| e.to_string());
            let _ = tx.send(AppEvent::MessageSent(res));
        });
    }

    pub fn create_squad(&mut self) {
        let name = self.new_squad_name.trim().to_string();
        if name.is_empty() {
            return;
        }
        self.create_squad_open = false;
        self.new_squad_name.clear();
        let client = self.client.clone();
        let tx = self.tx.clone();
        let color = self.cfg.accent.clone();
        self.rt.spawn(async move {
            match client
                .create_squad(CreateSquadRequest {
                    name,
                    icon_color: Some(color),
                })
                .await
            {
                Ok(detail) => {
                    let sid = detail.squad.id.clone();
                    let _ = tx.send(AppEvent::SquadDetailLoaded(Ok(detail)));
                    if let Ok(squads) = client.list_squads().await {
                        let _ = tx.send(AppEvent::SquadsLoaded(Ok(squads)));
                    }
                    let _ = tx.send(AppEvent::Toast(
                        format!("Squad created! ({sid})"),
                        ToastKind::Success,
                    ));
                }
                Err(e) => {
                    let _ = tx.send(AppEvent::Toast(e.to_string(), ToastKind::Error));
                }
            }
        });
    }

    pub fn join_squad(&mut self) {
        let code = self.join_invite_code.trim().to_string();
        if code.is_empty() {
            return;
        }
        self.join_squad_open = false;
        self.join_invite_code.clear();
        let client = self.client.clone();
        let tx = self.tx.clone();
        self.rt.spawn(async move {
            match client.join_squad(&code).await {
                Ok(detail) => {
                    let name = detail.squad.name.clone();
                    let _ = tx.send(AppEvent::SquadDetailLoaded(Ok(detail)));
                    if let Ok(squads) = client.list_squads().await {
                        let _ = tx.send(AppEvent::SquadsLoaded(Ok(squads)));
                    }
                    let _ = tx.send(AppEvent::Toast(
                        format!("Joined squad \"{name}\"!"),
                        ToastKind::Success,
                    ));
                }
                Err(e) => {
                    let _ = tx.send(AppEvent::Toast(e.to_string(), ToastKind::Error));
                }
            }
        });
    }

    pub fn create_album(&mut self) {
        let Some(sid) = self.active_squad_id.clone() else {
            return;
        };
        let name = self.new_album_name.trim().to_string();
        if name.is_empty() {
            return;
        }
        let description = self.new_album_desc.trim().to_string();
        self.create_album_open = false;
        self.new_album_name.clear();
        self.new_album_desc.clear();
        let client = self.client.clone();
        let tx = self.tx.clone();
        self.rt.spawn(async move {
            match client
                .create_album(&sid, CreateAlbumRequest { name, description })
                .await
            {
                Ok(album) => {
                    let _ = tx.send(AppEvent::Toast(
                        format!("Created album \"{}\"", album.name),
                        ToastKind::Success,
                    ));
                    if let Ok(detail) = client.get_squad(&sid).await {
                        let _ = tx.send(AppEvent::SquadDetailLoaded(Ok(detail)));
                    }
                }
                Err(e) => {
                    let _ = tx.send(AppEvent::Toast(e.to_string(), ToastKind::Error));
                }
            }
        });
    }

    pub fn create_channel(&mut self) {
        let Some(sid) = self.active_squad_id.clone() else {
            return;
        };
        let name = self.new_channel_name.trim().to_string();
        if name.is_empty() {
            return;
        }
        let kind = self.new_channel_kind.clone();
        self.create_channel_open = false;
        self.new_channel_name.clear();
        let client = self.client.clone();
        let tx = self.tx.clone();
        self.rt.spawn(async move {
            match client
                .create_channel(&sid, CreateChannelRequest { name, kind })
                .await
            {
                Ok(ch) => {
                    let _ = tx.send(AppEvent::Toast(
                        format!("Created channel \"{}\"", ch.name),
                        ToastKind::Success,
                    ));
                    if let Ok(detail) = client.get_squad(&sid).await {
                        let _ = tx.send(AppEvent::SquadDetailLoaded(Ok(detail)));
                    }
                }
                Err(e) => {
                    let _ = tx.send(AppEvent::Toast(e.to_string(), ToastKind::Error));
                }
            }
        });
    }

    pub fn create_dm(&mut self) {
        let username = self.new_dm_username.trim().to_string();
        if username.is_empty() {
            return;
        }
        self.new_dm_open = false;
        self.new_dm_username.clear();
        let client = self.client.clone();
        let tx = self.tx.clone();
        self.rt.spawn(async move {
            match client.create_dm(&username).await {
                Ok(dm) => {
                    let cid = dm.channel_id.clone();
                    if let Ok(dms) = client.list_dms().await {
                        let _ = tx.send(AppEvent::DmsLoaded(Ok(dms)));
                    }
                    if let Ok(msgs) = client.list_messages(&cid, None, Some(80)).await {
                        let _ = tx.send(AppEvent::ChannelMessagesLoaded(cid, Ok(msgs)));
                    }
                }
                Err(e) => {
                    let _ = tx.send(AppEvent::Toast(e.to_string(), ToastKind::Error));
                }
            }
        });
    }

    pub fn start_medal_scan(&mut self) {
        self.medal_modal.open = true;
        self.medal_modal.scanning = true;
        self.medal_modal.result = None;
        let cfg = self.cfg.clone();
        let lib = Arc::clone(&self.library);
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let (clips, folder) = medal::scan(&cfg, &lib);
            let _ = tx.send(AppEvent::MedalScanned(clips, folder));
        });
    }

    pub fn start_medal_import(&mut self) {
        if self.medal_modal.running || self.medal_modal.clips.is_empty() {
            return;
        }
        let Some(exe) = self.ffmpeg_exe.clone() else {
            self.push_toast("FFmpeg is required for Medal import.", ToastKind::Error);
            return;
        };
        self.medal_modal.running = true;
        self.medal_modal.progress = 0;
        self.medal_modal.status_text = "Starting import...".into();
        self.medal_modal.cancel.store(false, Ordering::SeqCst);

        let cfg = self.cfg.clone();
        let enc = self.recorder.encoder(&cfg, Some(&exe));
        let lib = Arc::clone(&self.library);
        let clips = self.medal_modal.clips.clone();
        let move_files = self.medal_modal.move_files;
        let compress = self.medal_modal.compress;
        let cancel = Arc::clone(&self.medal_modal.cancel);
        let tx = self.tx.clone();

        std::thread::spawn(move || {
            let tx_p = tx.clone();
            let res = medal::import_clips(
                &cfg,
                &exe,
                enc.as_ref(),
                &lib,
                &clips,
                move_files,
                compress,
                &cancel,
                &move |pct, text| {
                    let _ = tx_p.send(AppEvent::MedalProgress(pct, text.to_string()));
                },
            );
            let _ = tx.send(AppEvent::MedalDone(Ok(res)));
        });
    }

    pub fn update_profile(&mut self, display_name: String, avatar_color: String) {
        let client = self.client.clone();
        let tx = self.tx.clone();
        self.rt.spawn(async move {
            let res = client
                .update_profile(UpdateProfileRequest {
                    display_name: Some(display_name),
                    avatar_color: Some(avatar_color),
                })
                .await
                .map_err(|e| e.to_string());
            let _ = tx.send(AppEvent::MeLoaded(res));
        });
    }

    pub fn active_squad_detail(&self) -> Option<&SquadDetail> {
        self.active_squad_id
            .as_ref()
            .and_then(|id| self.squad_details.get(id))
    }

    pub fn filtered_clips(&self) -> Vec<ClipEntry> {
        let q = self.search.trim().to_ascii_lowercase();
        let fav_only = self.nav == NavTab::Favorites;
        let mut out: Vec<ClipEntry> = self
            .clips
            .iter()
            .filter(|c| !fav_only || c.favorite)
            .filter(|c| {
                if q.is_empty() {
                    return true;
                }
                c.title.to_ascii_lowercase().contains(&q)
                    || c.game
                        .as_deref()
                        .is_some_and(|g| g.to_ascii_lowercase().contains(&q))
            })
            .cloned()
            .collect();
        match self.sort {
            SortMode::Newest => out.sort_by(|a, b| b.created.cmp(&a.created)),
            SortMode::Oldest => out.sort_by(|a, b| a.created.cmp(&b.created)),
            SortMode::Name => out.sort_by(|a, b| {
                a.title
                    .to_ascii_lowercase()
                    .cmp(&b.title.to_ascii_lowercase())
            }),
            SortMode::Largest => out.sort_by(|a, b| b.size.cmp(&a.size)),
            SortMode::Longest => out.sort_by(|a, b| {
                b.duration
                    .partial_cmp(&a.duration)
                    .unwrap_or(std::cmp::Ordering::Equal)
            }),
        }
        out
    }

    pub fn shutdown(&mut self) {
        self.close_local_clip();
        self.close_squad_clip();
        self.leave_voice();
        if let Some(ws) = self.ws_handle.take() {
            ws.close();
        }
        self.recorder.stop();
        self.hotkeys.unregister_all();
    }
}

fn update_frame_texture(
    ctx: &egui::Context,
    name: &str,
    frame: &VideoFrame,
    slot: &mut Option<TextureHandle>,
    last_pts: &mut f64,
) {
    if (frame.pts_sec - *last_pts).abs() < 0.001 && slot.is_some() {
        return;
    }
    let expected = frame.width as usize * frame.height as usize * 4;
    if frame.rgba.len() != expected || frame.width == 0 || frame.height == 0 {
        return;
    }
    *last_pts = frame.pts_sec;
    let img = ColorImage::from_rgba_unmultiplied(
        [frame.width as usize, frame.height as usize],
        &frame.rgba,
    );
    match slot {
        Some(tex) => tex.set(img, TextureOptions::LINEAR),
        None => {
            *slot = Some(ctx.load_texture(name, img, TextureOptions::LINEAR));
        }
    }
}
