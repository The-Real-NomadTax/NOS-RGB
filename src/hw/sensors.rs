//! CPU and GPU temperatures from hwmon.

use std::fs;
use std::path::{Path, PathBuf};

#[derive(Default)]
pub struct Sensors {
    cpu: Option<PathBuf>,
    gpu: Option<PathBuf>,
}

impl Sensors {
    pub fn detect() -> Sensors {
        let mut found = Sensors::default();
        let Ok(entries) = fs::read_dir("/sys/class/hwmon") else { return found };
        for dir in entries.flatten().map(|e| e.path()) {
            let temp = dir.join("temp1_input");
            match fs::read_to_string(dir.join("name")).unwrap_or_default().trim() {
                "k10temp" | "zenpower" | "coretemp" => found.cpu = Some(temp),
                // Integrated graphics expose amdgpu too; only a card has its own fan.
                "amdgpu" if dir.join("fan1_input").exists() || found.gpu.is_none() => found.gpu = Some(temp),
                _ => {}
            }
        }
        found
    }

    pub fn cpu(&self) -> Option<f32> {
        self.cpu.as_deref().and_then(read)
    }

    pub fn gpu(&self) -> Option<f32> {
        self.gpu.as_deref().and_then(read)
    }
}

fn read(path: &Path) -> Option<f32> {
    fs::read_to_string(path).ok()?.trim().parse::<f32>().ok().map(|milli| milli / 1000.0)
}
