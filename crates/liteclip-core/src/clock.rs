use std::time::{SystemTime, UNIX_EPOCH};

/// 1 second in 100-nanosecond ticks, matching Windows WASAPI QPC timestamps.
pub const SEC: i64 = 10_000_000;

/// .NET `DateTime` ticks (100 ns intervals since 0001-01-01T00:00:00Z) at Unix epoch (1970-01-01).
const DOTNET_EPOCH_TICKS: i64 = 621_355_968_000_000_000;

/// Monotonic high-resolution timestamp in 100 ns units, matching WASAPI QPC timestamps on Windows.
#[cfg(windows)]
pub fn now() -> i64 {
    use std::sync::OnceLock;
    use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};

    static FREQ: OnceLock<i64> = OnceLock::new();
    let freq = *FREQ.get_or_init(|| {
        let mut f: i64 = 0;
        unsafe {
            let _ = QueryPerformanceFrequency(&mut f);
        }
        f.max(1)
    });

    let mut t: i64 = 0;
    unsafe {
        let _ = QueryPerformanceCounter(&mut t);
    }
    (t / freq) * SEC + (t % freq) * SEC / freq
}

/// Non-Windows fallback monotonic timestamp in 100 ns units.
#[cfg(not(windows))]
pub fn now() -> i64 {
    use std::sync::OnceLock;
    use std::time::Instant;

    static START: OnceLock<Instant> = OnceLock::new();
    let start = START.get_or_init(Instant::now);
    (start.elapsed().as_nanos() / 100) as i64
}

/// Current UTC wall-clock time as Unix milliseconds.
pub fn unix_ms_now() -> i64 {
    system_time_to_unix_ms(SystemTime::now())
}

/// Converts a `SystemTime` to Unix milliseconds.
pub fn system_time_to_unix_ms(st: SystemTime) -> i64 {
    match st.duration_since(UNIX_EPOCH) {
        Ok(d) => (d.as_secs() as i64) * 1000 + (d.subsec_millis() as i64),
        Err(e) => {
            let d = e.duration();
            -((d.as_secs() as i64) * 1000 + (d.subsec_millis() as i64))
        }
    }
}

/// Converts a `SystemTime` to C#/.NET `DateTime.UtcNow.Ticks` (100 ns units since 0001-01-01 UTC),
/// ensuring 100% `Mtime` compatibility with existing LiteClip `library.json` files.
pub fn system_time_to_dotnet_ticks(st: SystemTime) -> i64 {
    match st.duration_since(UNIX_EPOCH) {
        Ok(d) => {
            (d.as_secs() as i64) * SEC + DOTNET_EPOCH_TICKS + (d.subsec_nanos() as i64) / 100
        }
        Err(e) => {
            let d = e.duration();
            DOTNET_EPOCH_TICKS - (d.as_secs() as i64) * SEC - (d.subsec_nanos() as i64) / 100
        }
    }
}
