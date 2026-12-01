use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

/// Default frame capture cadence for [`SimulatorFrameStream`] (500ms / 2 FPS).
pub const DEFAULT_SIMULATOR_FRAME_INTERVAL: Duration = Duration::from_millis(500);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DevicePlatform {
    Ios,
    Android,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EmulatorDevice {
    pub id: String,
    pub name: String,
    pub runtime: String,
    pub state: String,
    pub platform: DevicePlatform,
}

/// Manages native iOS Simulators (`xcrun simctl`) and Android emulators (`adb`).
pub struct DeviceEmulatorManager;

impl DeviceEmulatorManager {
    pub fn is_simctl_available() -> bool {
        Command::new("xcrun")
            .args(["--find", "simctl"])
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false)
    }

    pub fn list_all() -> Vec<EmulatorDevice> {
        let mut all = Self::list_ios_simulators().unwrap_or_default();
        if let Ok(mut android) = Self::list_android_emulators() {
            all.append(&mut android);
        }
        all
    }

    pub fn list_ios_simulators() -> Result<Vec<EmulatorDevice>> {
        let out = Command::new("xcrun")
            .args(["simctl", "list", "devices", "available", "-j"])
            .output()?;
        if !out.status.success() {
            return Ok(Vec::new());
        }
        parse_simctl_devices_json(&String::from_utf8_lossy(&out.stdout))
    }

    pub fn list_android_emulators() -> Result<Vec<EmulatorDevice>> {
        let out = match Command::new("adb").arg("devices").output() {
            Ok(o) => o,
            Err(_) => return Ok(Vec::new()),
        };
        if !out.status.success() {
            return Ok(Vec::new());
        }
        let text = String::from_utf8_lossy(&out.stdout);
        let mut devices = Vec::new();
        for line in text.lines().skip(1) {
            let mut parts = line.split_whitespace();
            if let (Some(id), Some(state)) = (parts.next(), parts.next()) {
                devices.push(EmulatorDevice {
                    id: id.to_string(),
                    name: id.to_string(),
                    runtime: "Android".into(),
                    state: state.to_string(),
                    platform: DevicePlatform::Android,
                });
            }
        }
        Ok(devices)
    }

    pub fn boot_ios_simulator(udid: &str) -> Result<()> {
        let out = Command::new("xcrun")
            .args(["simctl", "boot", udid])
            .output()?;
        if !out.status.success() {
            let err = String::from_utf8_lossy(&out.stderr);
            if !err.contains("Booted") {
                bail!("simctl boot failed: {err}");
            }
        }
        let _ = Command::new("open").args(["-a", "Simulator"]).spawn();
        Ok(())
    }

    /// Boots an iOS Simulator, waits until `xcrun simctl bootstatus` reports it is ready,
    /// and returns a human-readable summary string describing the booted device.
    pub fn boot_and_wait_summary(udid: &str) -> Result<String> {
        if !Self::is_simctl_available() {
            bail!("xcrun simctl is not available on this host");
        }
        Self::boot_ios_simulator(udid)?;

        let status_out = Command::new("xcrun")
            .args(["simctl", "bootstatus", udid])
            .output()?;
        if !status_out.status.success() {
            bail!(
                "simctl bootstatus failed: {}",
                String::from_utf8_lossy(&status_out.stderr)
            );
        }

        let devices = Self::list_ios_simulators().unwrap_or_default();
        let matched = devices.iter().find(|d| d.id == udid);
        Ok(format_boot_summary(udid, matched))
    }

    pub fn shutdown_ios_simulator(udid: &str) -> Result<()> {
        let out = Command::new("xcrun")
            .args(["simctl", "shutdown", udid])
            .output()?;
        if !out.status.success() {
            let err = String::from_utf8_lossy(&out.stderr);
            if !err.contains("Shutdown") {
                bail!("simctl shutdown failed: {err}");
            }
        }
        Ok(())
    }

    pub fn open_url_in_simulator(udid: &str, url: &str) -> Result<()> {
        let out = Command::new("xcrun")
            .args(["simctl", "openurl", udid, url])
            .output()?;
        if !out.status.success() {
            bail!(
                "simctl openurl failed: {}",
                String::from_utf8_lossy(&out.stderr)
            );
        }
        Ok(())
    }

    pub fn set_ios_appearance(udid: &str, dark: bool) -> Result<()> {
        let mode = ios_appearance_arg(dark);
        let out = Command::new("xcrun")
            .args(["simctl", "ui", udid, "appearance", mode])
            .output()?;
        if !out.status.success() {
            bail!(
                "simctl ui appearance failed: {}",
                String::from_utf8_lossy(&out.stderr)
            );
        }
        Ok(())
    }

    pub fn capture_simulator_screenshot(udid: &str, out_path: impl AsRef<Path>) -> Result<()> {
        let out = Command::new("xcrun")
            .args([
                "simctl",
                "io",
                udid,
                "screenshot",
                &out_path.as_ref().to_string_lossy(),
            ])
            .output()?;
        if !out.status.success() {
            bail!(
                "simctl screenshot failed: {}",
                String::from_utf8_lossy(&out.stderr)
            );
        }
        Ok(())
    }
}

/// Background thread-driven frame poller for a booted iOS Simulator
/// (`xcrun simctl io <udid> screenshot <path>`).
///
/// Each captured PNG is written atomically via temp-file rename and increments
/// [`Self::frame_counter`], allowing GPUI to reload the frame image only when a new frame lands.
pub struct SimulatorFrameStream {
    udid: String,
    interval: Duration,
    output_dir: PathBuf,
    cleanup_dir_on_drop: bool,
    stop_flag: Arc<AtomicBool>,
    wake_signal: Arc<(Mutex<bool>, Condvar)>,
    latest_frame: Arc<Mutex<Option<PathBuf>>>,
    frame_counter: Arc<AtomicU64>,
    last_error: Arc<Mutex<Option<String>>>,
    worker: Mutex<Option<JoinHandle<()>>>,
}

impl std::fmt::Debug for SimulatorFrameStream {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SimulatorFrameStream")
            .field("udid", &self.udid)
            .field("interval", &self.interval)
            .field("running", &self.is_running())
            .field("frame_counter", &self.frame_counter())
            .field("latest_frame", &self.latest_frame_path())
            .finish()
    }
}

impl SimulatorFrameStream {
    /// Starts streaming screenshots for the given booted iOS Simulator `udid`.
    ///
    /// Pass `None` for `interval` to use [`DEFAULT_SIMULATOR_FRAME_INTERVAL`] (500ms / 2 FPS).
    pub fn start(udid: impl Into<String>, interval: Option<Duration>) -> Result<Self> {
        let output_dir = std::env::temp_dir()
            .join(format!("athena-sim-stream-{}", uuid::Uuid::new_v4()));
        let interval = interval.unwrap_or(DEFAULT_SIMULATOR_FRAME_INTERVAL);
        let mut stream = Self::start_with_capturer(
            udid,
            output_dir,
            interval,
            |device_udid, path| DeviceEmulatorManager::capture_simulator_screenshot(device_udid, path),
        )?;
        stream.cleanup_dir_on_drop = true;
        Ok(stream)
    }

    /// Starts a frame stream writing PNGs into `output_dir` with a custom frame capture function.
    pub fn start_with_capturer<F>(
        udid: impl Into<String>,
        output_dir: PathBuf,
        interval: Duration,
        capturer: F,
    ) -> Result<Self>
    where
        F: Fn(&str, &Path) -> Result<()> + Send + 'static,
    {
        std::fs::create_dir_all(&output_dir)?;

        let udid = udid.into();
        let interval = interval.max(Duration::from_millis(10));
        let stop_flag = Arc::new(AtomicBool::new(false));
        let wake_signal = Arc::new((Mutex::new(false), Condvar::new()));
        let latest_frame = Arc::new(Mutex::new(None));
        let frame_counter = Arc::new(AtomicU64::new(0));
        let last_error = Arc::new(Mutex::new(None));

        let worker_udid = udid.clone();
        let worker_dir = output_dir.clone();
        let worker_stop = stop_flag.clone();
        let worker_wake = wake_signal.clone();
        let worker_latest = latest_frame.clone();
        let worker_counter = frame_counter.clone();
        let worker_error = last_error.clone();

        let handle = std::thread::Builder::new()
            .name(format!("athena-sim-stream-{}", &udid.chars().take(8).collect::<String>()))
            .spawn(move || {
                let mut seq: u64 = 0;
                let mut previous_paths: Vec<PathBuf> = Vec::new();

                while !worker_stop.load(Ordering::SeqCst) {
                    seq = seq.saturating_add(1);
                    let tmp_path = worker_dir.join(format!("frame-{seq}.tmp.png"));
                    let final_path = worker_dir.join(format!("frame-{seq}.png"));

                    match capturer(&worker_udid, &tmp_path) {
                        Ok(()) => {
                            let publish_result = if tmp_path.exists() {
                                std::fs::rename(&tmp_path, &final_path)
                            } else {
                                Ok(())
                            };
                            match publish_result {
                                Ok(()) => {
                                    if let Ok(mut guard) = worker_latest.lock() {
                                        *guard = Some(final_path.clone());
                                    }
                                    worker_counter.fetch_add(1, Ordering::SeqCst);
                                    if let Ok(mut err_guard) = worker_error.lock() {
                                        *err_guard = None;
                                    }
                                    previous_paths.push(final_path);
                                    while previous_paths.len() > 2 {
                                        let stale = previous_paths.remove(0);
                                        let _ = std::fs::remove_file(stale);
                                    }
                                }
                                Err(err) => {
                                    let _ = std::fs::remove_file(&tmp_path);
                                    if let Ok(mut err_guard) = worker_error.lock() {
                                        *err_guard = Some(err.to_string());
                                    }
                                }
                            }
                        }
                        Err(err) => {
                            let _ = std::fs::remove_file(&tmp_path);
                            if let Ok(mut err_guard) = worker_error.lock() {
                                *err_guard = Some(err.to_string());
                            }
                        }
                    }

                    if worker_stop.load(Ordering::SeqCst) {
                        break;
                    }

                    let (lock, cvar) = &*worker_wake;
                    if let Ok(guard) = lock.lock()
                        && !*guard
                    {
                        let _ = cvar.wait_timeout(guard, interval);
                    }
                }
            })?;

        Ok(Self {
            udid,
            interval,
            output_dir,
            cleanup_dir_on_drop: false,
            stop_flag,
            wake_signal,
            latest_frame,
            frame_counter,
            last_error,
            worker: Mutex::new(Some(handle)),
        })
    }

    pub fn udid(&self) -> &str {
        &self.udid
    }

    pub fn interval(&self) -> Duration {
        self.interval
    }

    pub fn is_running(&self) -> bool {
        !self.stop_flag.load(Ordering::SeqCst)
    }

    pub fn stop_flag(&self) -> Arc<AtomicBool> {
        self.stop_flag.clone()
    }

    /// Returns the path to the most recently captured simulator frame PNG, if any.
    pub fn latest_frame_path(&self) -> Option<PathBuf> {
        self.latest_frame.lock().ok().and_then(|g| g.clone())
    }

    /// Monotonically increasing count of successfully captured frames.
    pub fn frame_counter(&self) -> u64 {
        self.frame_counter.load(Ordering::SeqCst)
    }

    /// Last capture error encountered by the background poller, if any.
    pub fn last_error(&self) -> Option<String> {
        self.last_error.lock().ok().and_then(|g| g.clone())
    }

    /// Signals cancellation and joins the background poller cleanly without hanging.
    pub fn stop(&self) {
        self.stop_flag.store(true, Ordering::SeqCst);
        let (lock, cvar) = &*self.wake_signal;
        if let Ok(mut stopped) = lock.lock() {
            *stopped = true;
            cvar.notify_all();
        }
        if let Ok(mut worker) = self.worker.lock()
            && let Some(handle) = worker.take()
        {
            let _ = handle.join();
        }
    }
}

impl Drop for SimulatorFrameStream {
    fn drop(&mut self) {
        self.stop();
        if self.cleanup_dir_on_drop {
            let _ = std::fs::remove_dir_all(&self.output_dir);
        }
    }
}

pub fn parse_simctl_devices_json(raw: &str) -> Result<Vec<EmulatorDevice>> {
    let val: Value = serde_json::from_str(raw)?;
    let mut devices = Vec::new();
    if let Some(map) = val.get("devices").and_then(|d| d.as_object()) {
        for (runtime, list) in map {
            let short_runtime = runtime
                .rsplit('.')
                .next()
                .unwrap_or(runtime)
                .replace('-', " ");
            if let Some(arr) = list.as_array() {
                for item in arr {
                    let available = item
                        .get("isAvailable")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(true);
                    if !available {
                        continue;
                    }
                    if let (Some(udid), Some(name), Some(state)) = (
                        item.get("udid").and_then(|v| v.as_str()),
                        item.get("name").and_then(|v| v.as_str()),
                        item.get("state").and_then(|v| v.as_str()),
                    ) {
                        devices.push(EmulatorDevice {
                            id: udid.to_string(),
                            name: name.to_string(),
                            runtime: short_runtime.clone(),
                            state: state.to_string(),
                            platform: DevicePlatform::Ios,
                        });
                    }
                }
            }
        }
    }
    Ok(devices)
}

fn format_boot_summary(udid: &str, device: Option<&EmulatorDevice>) -> String {
    match device {
        Some(dev) => format!(
            "Booted {} ({}, {}) [{}]",
            dev.name, dev.runtime, dev.state, udid
        ),
        None => format!("Booted iOS Simulator [{udid}]"),
    }
}

fn ios_appearance_arg(dark: bool) -> &'static str {
    if dark { "dark" } else { "light" }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    #[test]
    fn ios_appearance_arg_maps_dark_and_light() {
        assert_eq!(ios_appearance_arg(true), "dark");
        assert_eq!(ios_appearance_arg(false), "light");
    }

    #[test]
    fn parses_simctl_json_output() {
        let sample = r#"{
            "devices": {
                "com.apple.CoreSimulator.SimRuntime.iOS-27-0": [
                    {
                        "udid": "6777DD26-BB80-42A4-ACCD-856C0B02B5B9",
                        "name": "iPhone 18 Pro",
                        "state": "Shutdown",
                        "isAvailable": true
                    },
                    {
                        "udid": "OLD-UNAVAILABLE",
                        "name": "iPhone 11",
                        "state": "Shutdown",
                        "isAvailable": false
                    }
                ]
            }
        }"#;
        let parsed = parse_simctl_devices_json(sample).unwrap();
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].name, "iPhone 18 Pro");
        assert_eq!(parsed[0].runtime, "iOS 27 0");
    }

    #[test]
    fn formats_boot_summary_with_and_without_device_metadata() {
        let dev = EmulatorDevice {
            id: "UDID-123".into(),
            name: "iPhone 18 Pro".into(),
            runtime: "iOS 27 0".into(),
            state: "Booted".into(),
            platform: DevicePlatform::Ios,
        };
        assert_eq!(
            format_boot_summary("UDID-123", Some(&dev)),
            "Booted iPhone 18 Pro (iOS 27 0, Booted) [UDID-123]"
        );
        assert_eq!(
            format_boot_summary("UDID-999", None),
            "Booted iOS Simulator [UDID-999]"
        );
    }

    #[test]
    fn simulator_frame_stream_captures_and_stops_cleanly_without_hanging() {
        let test_dir = std::env::temp_dir()
            .join(format!("athena-sim-stream-test-{}", uuid::Uuid::new_v4()));

        // Use a long interval (10s) to verify stop() wakes the condvar immediately
        // instead of blocking for the full poll interval.
        let stream = SimulatorFrameStream::start_with_capturer(
            "TEST-UDID-1234",
            test_dir.clone(),
            Duration::from_secs(10),
            |_udid, path| {
                std::fs::write(path, b"PNGDATA")?;
                Ok(())
            },
        )
        .unwrap();

        assert!(stream.is_running());
        assert_eq!(stream.udid(), "TEST-UDID-1234");
        assert_eq!(stream.interval(), Duration::from_secs(10));

        // Wait briefly for the first frame to land.
        let deadline = Instant::now() + Duration::from_secs(2);
        while stream.frame_counter() == 0 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }

        assert!(stream.frame_counter() >= 1);
        let latest = stream
            .latest_frame_path()
            .expect("latest frame path should be populated");
        assert!(latest.exists());
        assert_eq!(stream.last_error(), None);

        let stop_start = Instant::now();
        stream.stop();
        let stop_elapsed = stop_start.elapsed();
        assert!(
            stop_elapsed < Duration::from_secs(2),
            "stop() took too long: {stop_elapsed:?}"
        );
        assert!(!stream.is_running());
        assert!(stream.stop_flag().load(Ordering::SeqCst));

        // Calling stop() a second time is an idempotent no-op.
        stream.stop();

        let _ = std::fs::remove_dir_all(&test_dir);
    }
}
