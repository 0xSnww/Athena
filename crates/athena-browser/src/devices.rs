use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::Path;
use std::process::Command;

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

fn ios_appearance_arg(dark: bool) -> &'static str {
    if dark { "dark" } else { "light" }
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
