use crate::clock;
use crate::config::Config;
use crate::encoders::{self, Encoder};
use crate::ffmpeg::CREATE_NO_WINDOW;
use crate::win32;
use parking_lot::{Mutex, RwLock};
use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Read};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, Ordering};
use std::thread::JoinHandle;
use std::time::Duration;

#[cfg(windows)]
use std::os::windows::process::CommandExt;

const VIDEO_PID: u16 = 0x100;
const PMT_PID: u16 = 0x1000;
const MAX_BUFFER_BYTES: usize = 900 * 1024 * 1024;
const MAX_CHUNK_BYTES: usize = 400 * 1024 * 1024;

#[derive(Debug, Clone)]
pub struct VideoSegment {
    pub pat: [u8; 188],
    pub pmt: [u8; 188],
    pub parts: Vec<Vec<u8>>,
    pub start_wall: i64,
    pub end_wall: i64,
}

#[derive(Debug, Clone)]
pub struct VideoSnapshot {
    pub segments: Vec<VideoSegment>,
    pub requested_seconds: i32,
}

impl VideoSnapshot {
    pub fn start_wall(&self) -> i64 {
        self.segments.first().map_or(0, |s| s.start_wall)
    }

    pub fn end_wall(&self) -> i64 {
        self.segments.last().map_or(0, |s| s.end_wall)
    }
}

#[derive(Clone)]
struct Chunk {
    session: i32,
    pts: i64,
    start_wall: i64,
    end_wall: i64,
    pat: [u8; 188],
    pmt: [u8; 188],
    data: Vec<u8>,
}

struct CaptureBuffer {
    chunks: Vec<Chunk>,
    session_id: i32,
    current: Option<Vec<u8>>,
    current_pts: i64,
    pat: [u8; 188],
    pmt: [u8; 188],
    have_pat: bool,
    have_pmt: bool,
    last_raw: i64,
    wrap_add: i64,
    last_pts: i64,
    complete_pts: i64,
    frame_start_len: usize,
    min_cur: i64,
    min_prev: i64,
    bucket_start: i64,
    last_chunk_size: usize,
}

impl CaptureBuffer {
    fn new() -> Self {
        Self {
            chunks: Vec::new(),
            session_id: 1,
            current: None,
            current_pts: 0,
            pat: [0u8; 188],
            pmt: [0u8; 188],
            have_pat: false,
            have_pmt: false,
            last_raw: -1,
            wrap_add: 0,
            last_pts: -1,
            complete_pts: -1,
            frame_start_len: 0,
            min_cur: i64::MAX,
            min_prev: i64::MAX,
            bucket_start: 0,
            last_chunk_size: 1 << 20,
        }
    }

    fn has_offset(&self) -> bool {
        self.min_cur != i64::MAX || self.min_prev != i64::MAX
    }

    fn update_offset(&mut self, off: i64, now: i64) {
        if now - self.bucket_start > 10 * clock::SEC {
            self.min_prev = self.min_cur;
            self.min_cur = i64::MAX;
            self.bucket_start = now;
        }
        if off < self.min_cur {
            self.min_cur = off;
        }
    }

    fn wall(&self, pts: i64, video_latency_ms: i32) -> i64 {
        pts * 1000 / 9 + self.min_cur.min(self.min_prev) - (video_latency_ms as i64) * 10_000
    }

    fn chunk_start_wall(&self, c: &Chunk, video_latency_ms: i32) -> i64 {
        if c.session == self.session_id && self.has_offset() {
            self.wall(c.pts, video_latency_ms)
        } else {
            c.start_wall
        }
    }

    fn prune_chunks(&mut self, ref_wall: i64, cfg: &Config) {
        let keep = (cfg.buffer_seconds() as i64 + 4) * clock::SEC;
        while self.chunks.len() > 1
            && ref_wall - self.chunk_start_wall(&self.chunks[1], cfg.video_latency_ms) >= keep
        {
            self.chunks.remove(0);
        }
        let mut total: usize = self.chunks.iter().map(|c| c.data.len()).sum();
        while self.chunks.len() > 1 && total > MAX_BUFFER_BYTES {
            total = total.saturating_sub(self.chunks[0].data.len());
            self.chunks.remove(0);
        }
    }

    fn finish_chunk(&mut self, next_pts: i64, cfg: &Config) {
        if !self.have_pat || !self.have_pmt || !self.has_offset() {
            return;
        }
        let Some(data) = self.current.take() else {
            return;
        };
        if data.is_empty() {
            return;
        }
        self.last_chunk_size = data.len();
        let frame_dur = clock::SEC / cfg.record_fps().max(1) as i64;
        let start_w = self.wall(self.current_pts, cfg.video_latency_ms);
        let end_w = if next_pts > self.current_pts {
            self.wall(next_pts, cfg.video_latency_ms)
        } else {
            let last_complete = if self.complete_pts >= self.current_pts {
                self.complete_pts
            } else {
                self.current_pts
            };
            self.wall(last_complete, cfg.video_latency_ms) + frame_dur
        };
        self.chunks.push(Chunk {
            session: self.session_id,
            pts: self.current_pts,
            start_wall: start_w,
            end_wall: end_w,
            pat: self.pat,
            pmt: self.pmt,
            data,
        });
        self.prune_chunks(end_w, cfg);
    }
}

struct VideoInner {
    cfg: Config,
    ffmpeg_exe: PathBuf,
    buf: Mutex<CaptureBuffer>,
    last_data: AtomicI64,
    state: RwLock<String>,
    enc: RwLock<Option<Encoder>>,
    active_pid: AtomicU32,
    err_tail: Mutex<VecDeque<String>>,
    stop: AtomicBool,
}

impl VideoInner {
    fn kill_active(&self) {
        let pid = self.active_pid.swap(0, Ordering::AcqRel);
        if pid != 0 {
            win32::terminate_pid(pid);
        }
    }

    fn tail(&self) -> String {
        let q = self.err_tail.lock();
        if q.is_empty() {
            "(none)".to_string()
        } else {
            q.iter().cloned().collect::<Vec<_>>().join(" | ")
        }
    }

    fn build_args(&self, enc: &Encoder) -> Vec<String> {
        let mut args = vec![
            "-hide_banner".to_string(),
            "-loglevel".into(),
            "error".into(),
            "-nostdin".into(),
            "-f".into(),
            "lavfi".into(),
            "-i".into(),
            enc.capture_filter(&self.cfg),
        ];
        args.extend(enc.live_args(&self.cfg));
        args.extend([
            "-f".into(),
            "mpegts".into(),
            "-mpegts_pmt_start_pid".into(),
            "0x1000".into(),
            "-mpegts_start_pid".into(),
            "0x100".into(),
            "-flush_packets".into(),
            "1".into(),
            "-muxdelay".into(),
            "0".into(),
            "pipe:1".into(),
        ]);
        args
    }

    fn feed_packet(&self, b: &[u8; 188], now: i64) {
        let pid = (((b[1] & 0x1F) as u16) << 8) | (b[2] as u16);
        if pid == 0 {
            let mut st = self.buf.lock();
            st.pat.copy_from_slice(b);
            st.have_pat = true;
            return;
        }
        if pid == PMT_PID {
            let mut st = self.buf.lock();
            st.pmt.copy_from_slice(b);
            st.have_pmt = true;
            return;
        }
        if pid != VIDEO_PID {
            return;
        }

        let pusi = (b[1] & 0x40) != 0;
        let afc = (b[3] >> 4) & 3;
        let mut p: usize = 4;
        let mut keyframe = false;
        if afc == 2 || afc == 3 {
            let len = b[4] as usize;
            if len > 0 && 5 < 188 {
                keyframe = (b[5] & 0x40) != 0; // Random Access Indicator
            }
            p = 5 + len;
        }

        let mut should_kill = false;
        {
            let mut st = self.buf.lock();
            if pusi
                && afc != 2
                && p + 14 <= 188
                && b[p] == 0
                && b[p + 1] == 0
                && b[p + 2] == 1
                && (b[p + 7] & 0x80) != 0
            {
                let raw: i64 = ((((b[p + 9] >> 1) & 7) as i64) << 30)
                    | ((b[p + 10] as i64) << 22)
                    | (((b[p + 11] >> 1) as i64) << 15)
                    | ((b[p + 12] as i64) << 7)
                    | ((b[p + 13] >> 1) as i64);
                if st.last_raw >= 0 && raw < st.last_raw - (1i64 << 32) {
                    st.wrap_add += 1i64 << 33; // 26.5h 33-bit PTS wraparound
                }
                st.last_raw = raw;
                let pts = raw + st.wrap_add;
                let finished = st.last_pts;
                st.last_pts = pts;
                st.update_offset(now - pts * 1000 / 9, now);

                if keyframe {
                    st.finish_chunk(pts, &self.cfg);
                    let cap = st.last_chunk_size + st.last_chunk_size / 4;
                    st.current = Some(Vec::with_capacity(cap.min(8 * 1024 * 1024)));
                    st.current_pts = pts;
                }
                if let Some(ref cur) = st.current {
                    st.frame_start_len = cur.len();
                    st.complete_pts = finished;
                }
            }

            if let Some(ref mut cur) = st.current {
                cur.extend_from_slice(b);
                if cur.len() > MAX_CHUNK_BYTES {
                    tracing::warn!("No keyframe for too long (>400 MB), restarting ffmpeg");
                    st.current = None;
                    st.chunks.clear();
                    should_kill = true;
                }
            }
        }
        if should_kill {
            self.kill_active();
        }
    }

    fn reset_session(&self, preserve_chunks: bool) {
        let mut st = self.buf.lock();
        if preserve_chunks && st.has_offset() {
            let frame_dur = clock::SEC / self.cfg.record_fps().max(1) as i64;
            if let Some(ref cur) = st.current
                && st.frame_start_len > 0
                && st.frame_start_len <= cur.len()
                && st.complete_pts >= st.current_pts
                && st.have_pat
                && st.have_pmt
            {
                let part = cur[..st.frame_start_len].to_vec();
                let start_wall = st.wall(st.current_pts, self.cfg.video_latency_ms);
                let end_wall = st.wall(st.complete_pts, self.cfg.video_latency_ms) + frame_dur;
                let session = st.session_id;
                let pts = st.current_pts;
                let pat = st.pat;
                let pmt = st.pmt;
                st.chunks.push(Chunk {
                    session,
                    pts,
                    start_wall,
                    end_wall,
                    pat,
                    pmt,
                    data: part,
                });
            }

            // Freeze wall-clock bounds on this session's chunks before resetting PTS offsets.
            let sid = st.session_id;
            let len = st.chunks.len();
            for i in 0..len {
                if st.chunks[i].session != sid {
                    continue;
                }
                let sw = st.wall(st.chunks[i].pts, self.cfg.video_latency_ms);
                let ew = if i + 1 < len && st.chunks[i + 1].session == sid {
                    st.wall(st.chunks[i + 1].pts, self.cfg.video_latency_ms)
                } else {
                    st.chunks[i].end_wall
                };
                st.chunks[i].start_wall = sw;
                st.chunks[i].end_wall = ew;
            }
            if let Some(last) = st.chunks.last() {
                let ref_wall = last.end_wall;
                st.prune_chunks(ref_wall, &self.cfg);
            }
        } else {
            st.chunks.clear();
        }

        st.session_id += 1;
        st.current = None;
        st.have_pat = false;
        st.have_pmt = false;
        st.last_raw = -1;
        st.wrap_add = 0;
        st.last_pts = -1;
        st.complete_pts = -1;
        st.frame_start_len = 0;
        st.min_cur = i64::MAX;
        st.min_prev = i64::MAX;
        st.bucket_start = 0;
    }

    fn snapshot_at(&self, seconds: i32, now: i64) -> Option<VideoSnapshot> {
        let st = self.buf.lock();
        let frame_dur = clock::SEC / self.cfg.record_fps().max(1) as i64;

        let mut all = Vec::with_capacity(st.chunks.len() + 1);
        for (i, c) in st.chunks.iter().enumerate() {
            let sw = st.chunk_start_wall(c, self.cfg.video_latency_ms);
            let mut ew = c.end_wall;
            if c.session == st.session_id && st.has_offset() {
                if i + 1 < st.chunks.len() && st.chunks[i + 1].session == st.session_id {
                    ew = st.wall(st.chunks[i + 1].pts, self.cfg.video_latency_ms);
                } else if st.current.is_some() {
                    ew = st.wall(st.current_pts, self.cfg.video_latency_ms);
                }
            }
            all.push(Chunk {
                session: c.session,
                pts: c.pts,
                start_wall: sw,
                end_wall: ew,
                pat: c.pat,
                pmt: c.pmt,
                data: c.data.clone(),
            });
        }

        if let Some(ref cur) = st.current
            && st.frame_start_len > 0
            && st.frame_start_len <= cur.len()
            && st.complete_pts >= st.current_pts
            && st.have_pat
            && st.have_pmt
            && st.has_offset()
        {
            all.push(Chunk {
                session: st.session_id,
                pts: st.current_pts,
                start_wall: st.wall(st.current_pts, self.cfg.video_latency_ms),
                end_wall: st.wall(st.complete_pts, self.cfg.video_latency_ms) + frame_dur,
                pat: st.pat,
                pmt: st.pmt,
                data: cur[..st.frame_start_len].to_vec(),
            });
        }

        if all.is_empty() {
            return None;
        }
        // Reject ancient footage if capture has been dead >12s.
        if now - all.last().unwrap().end_wall > 12 * clock::SEC {
            return None;
        }

        let target = now - (seconds as i64) * clock::SEC;
        let mut first = 0usize;
        for (i, c) in all.iter().enumerate() {
            if c.start_wall <= target {
                first = i;
            }
        }

        let mut segments: Vec<VideoSegment> = Vec::new();
        let mut cur_sess: Option<i32> = None;
        for c in all.into_iter().skip(first) {
            if cur_sess != Some(c.session) {
                segments.push(VideoSegment {
                    pat: c.pat,
                    pmt: c.pmt,
                    parts: Vec::new(),
                    start_wall: c.start_wall,
                    end_wall: c.end_wall,
                });
                cur_sess = Some(c.session);
            }
            if let Some(seg) = segments.last_mut() {
                seg.parts.push(c.data);
                if c.end_wall > seg.end_wall {
                    seg.end_wall = c.end_wall;
                }
            }
        }

        if segments.is_empty() {
            None
        } else {
            Some(VideoSnapshot {
                segments,
                requested_seconds: seconds,
            })
        }
    }

    fn run_loop(self: Arc<Self>) {
        let mut quick_fails = 0i32;
        let mut dda_streak = 0i32;
        let mut was_quiet = false;
        let mut last_logged_err: Option<String> = None;

        while !self.stop.load(Ordering::Acquire) {
            let need_pick = self.enc.read().is_none() || quick_fails >= 3;
            if need_pick {
                *self.state.write() = "starting".into();
                let (picked, waiting_for_screen) =
                    encoders::pick(&self.ffmpeg_exe, &self.cfg, quick_fails >= 3);
                *self.enc.write() = picked.clone();
                quick_fails = 0;
                if picked.is_none() {
                    if !waiting_for_screen {
                        *self.state.write() = "no encoder".into();
                    }
                    let ticks = if waiting_for_screen { 20 } else { 300 };
                    for _ in 0..ticks {
                        if self.stop.load(Ordering::Acquire) {
                            return;
                        }
                        std::thread::sleep(Duration::from_millis(100));
                    }
                    continue;
                }
            }

            let enc = self.enc.read().clone().unwrap();
            let started = clock::now();
            self.run_session(&enc, !was_quiet);
            if self.stop.load(Ordering::Acquire) {
                break;
            }

            let ran = clock::now() - started;
            let tail = self.tail();
            let locked = encoders::is_locked_error(&tail);
            let transient_dda = locked || encoders::is_transient_dda_error(&tail);

            // Preserve buffered chunks across DXGI restarts so clips stay full length.
            self.reset_session(true);

            if transient_dda {
                dda_streak = if ran < 5 * clock::SEC {
                    dda_streak + 1
                } else {
                    0
                };
                *self.state.write() = if locked || dda_streak >= 3 {
                    "starting".into()
                } else {
                    "recording".into()
                };
                if locked {
                    if !was_quiet {
                        tracing::info!("Waiting for screen access (locked or initializing)...");
                    }
                    was_quiet = true;
                    last_logged_err = None;
                } else {
                    if dda_streak <= 1 || last_logged_err.as_deref() != Some(tail.as_str()) {
                        tracing::warn!(
                            "DXGI reset ({} s), reconnecting: {}",
                            ran / clock::SEC,
                            tail
                        );
                        last_logged_err = Some(tail);
                    }
                    was_quiet = dda_streak >= 2;
                }
                if dda_streak == 0 && !encoders::is_primary_zero_copy_hevc(&enc) {
                    let (better, _) = encoders::pick(&self.ffmpeg_exe, &self.cfg, false);
                    if let Some(b) = better
                        && b.id() != enc.id()
                    {
                        *self.enc.write() = Some(b);
                    }
                }
                let wait_ms = if locked {
                    2000
                } else if dda_streak == 0 {
                    250
                } else if dda_streak == 1 {
                    800
                } else {
                    2000
                };
                for _ in 0..(wait_ms / 50) {
                    if self.stop.load(Ordering::Acquire) {
                        return;
                    }
                    std::thread::sleep(Duration::from_millis(50));
                }
                continue;
            }

            dda_streak = 0;
            was_quiet = false;
            last_logged_err = None;
            *self.state.write() = "restarting".into();
            tracing::warn!("ffmpeg stopped, restarting. Last output: {}", tail);

            let quick = ran < 10 * clock::SEC;
            quick_fails = if quick { quick_fails + 1 } else { 0 };
            let wait_ms = if quick { 5000 } else { 300 };
            for _ in 0..(wait_ms / 100) {
                if self.stop.load(Ordering::Acquire) {
                    return;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
        }
    }

    fn run_session(self: &Arc<Self>, enc: &Encoder, log_cmd: bool) {
        let args = self.build_args(enc);
        self.err_tail.lock().clear();
        if log_cmd {
            tracing::info!("ffmpeg {}", args.join(" "));
        }

        let mut cmd = Command::new(&self.ffmpeg_exe);
        cmd.args(&args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(windows)]
        cmd.creation_flags(CREATE_NO_WINDOW);

        let mut child = match cmd.spawn() {
            Ok(c) => c,
            Err(e) => {
                tracing::error!("video ffmpeg spawn failed: {e}");
                return;
            }
        };
        win32::kill_with_me(&child);
        self.active_pid.store(child.id(), Ordering::Release);
        self.last_data.store(0, Ordering::Release);

        let stderr_pipe = child.stderr.take();
        let err_inner = Arc::clone(self);
        let err_handle = std::thread::spawn(move || {
            if let Some(pipe) = stderr_pipe {
                let reader = BufReader::new(pipe);
                for line in reader.lines().map_while(Result::ok) {
                    let mut q = err_inner.err_tail.lock();
                    q.push_back(line);
                    while q.len() > 10 {
                        q.pop_front();
                    }
                }
            }
        });

        if !self.stop.load(Ordering::Acquire) {
            *self.state.write() = "recording".into();
            if let Some(mut stdout) = child.stdout.take() {
                let mut buf = vec![0u8; 188 * 1024];
                let mut have = 0usize;
                loop {
                    match stdout.read(&mut buf[have..]) {
                        Ok(0) => break,
                        Ok(n) => {
                            let now = clock::now();
                            self.last_data.store(now, Ordering::Release);
                            have += n;
                            let mut off = 0usize;
                            while have - off >= 188 {
                                if buf[off] != 0x47 {
                                    off += 1;
                                    continue;
                                }
                                let pkt: &[u8; 188] = (&buf[off..off + 188]).try_into().unwrap();
                                self.feed_packet(pkt, now);
                                off += 188;
                            }
                            if off > 0 {
                                buf.copy_within(off..have, 0);
                                have -= off;
                            }
                        }
                        Err(_) => break,
                    }
                }
            }
        }

        self.kill_active();
        let _ = child.kill();
        let _ = child.wait();
        let _ = err_handle.join();
    }
}

/// Continuously captures the desktop via FFmpeg GPU encoder into a keyframe-aligned MPEG-TS RAM buffer,
/// preserving buffered footage across transient DXGI Desktop Duplication resets.
pub struct VideoCapture {
    inner: Arc<VideoInner>,
    thread: Mutex<Option<JoinHandle<()>>>,
}

impl VideoCapture {
    pub fn new(cfg: Config, ffmpeg_exe: PathBuf) -> Self {
        Self {
            inner: Arc::new(VideoInner {
                cfg,
                ffmpeg_exe,
                buf: Mutex::new(CaptureBuffer::new()),
                last_data: AtomicI64::new(0),
                state: RwLock::new("starting".into()),
                enc: RwLock::new(None),
                active_pid: AtomicU32::new(0),
                err_tail: Mutex::new(VecDeque::with_capacity(16)),
                stop: AtomicBool::new(false),
            }),
            thread: Mutex::new(None),
        }
    }

    pub fn set_initial_encoder(&self, enc: Option<Encoder>) {
        *self.inner.enc.write() = enc;
    }

    pub fn start(&self) {
        let mut slot = self.thread.lock();
        if slot.is_some() {
            return;
        }
        self.inner.stop.store(false, Ordering::Release);
        let inner = Arc::clone(&self.inner);
        let handle = std::thread::Builder::new()
            .name("liteclip-video".into())
            .spawn(move || inner.run_loop())
            .ok();
        *slot = handle;
    }

    /// Feeds one 188-byte MPEG-TS packet with a given clock timestamp (public for deterministic testing).
    pub fn feed_packet(&self, packet: &[u8; 188], now: i64) {
        self.inner.feed_packet(packet, now);
    }

    /// Resets the current capture session, optionally preserving already-buffered chunks across DXGI resets.
    pub fn reset_session(&self, preserve_chunks: bool) {
        self.inner.reset_session(preserve_chunks);
    }

    /// Captures a snapshot of the last `seconds` of buffered video at timestamp `now` (public for testing).
    pub fn snapshot_at(&self, seconds: i32, now: i64) -> Option<VideoSnapshot> {
        self.inner.snapshot_at(seconds, now)
    }

    /// Captures a snapshot of the last `seconds` of buffered video as of `clock::now()`.
    pub fn snapshot(&self, seconds: i32) -> Option<VideoSnapshot> {
        self.inner.snapshot_at(seconds, clock::now())
    }

    /// Call periodically (e.g. every 1s) to detect and recover from a hung FFmpeg/driver session (>10s silent).
    pub fn check_stall(&self) {
        let last = self.inner.last_data.load(Ordering::Acquire);
        if self.inner.active_pid.load(Ordering::Acquire) != 0
            && last > 0
            && clock::now() - last > 10 * clock::SEC
        {
            tracing::warn!("ffmpeg sent nothing for 10s, restarting it");
            self.inner.last_data.store(0, Ordering::Release);
            self.inner.kill_active();
        }
    }

    pub fn state(&self) -> String {
        self.inner.state.read().clone()
    }

    pub fn encoder(&self) -> Option<Encoder> {
        self.inner.enc.read().clone()
    }

    pub fn stop(&self) {
        self.inner.stop.store(true, Ordering::Release);
        self.inner.kill_active();
        if let Some(h) = self.thread.lock().take() {
            let _ = h.join();
        }
        self.inner.reset_session(false);
    }
}

impl Drop for VideoCapture {
    fn drop(&mut self) {
        self.stop();
    }
}
