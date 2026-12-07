use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::util;

const MAX_SCAN_ENTRIES: usize = 200_000;

#[derive(Clone, Debug)]
pub struct ModelProbe {
    pub state: String,
    pub destination: String,
    pub detail: String,
}

impl Default for ModelProbe {
    fn default() -> Self {
        Self {
            state: "unknown".to_string(),
            destination: String::new(),
            detail: String::new(),
        }
    }
}

pub struct ModelScanner {
    server_dir: PathBuf,
    env: BTreeMap<String, String>,
}

fn is_model_weight(path: &Path) -> bool {
    let extension = path
        .extension()
        .map(|value| value.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    matches!(
        extension.as_str(),
        "safetensors" | "bin" | "ckpt" | "pt" | "pth" | "onnx" | "gguf"
    )
}

fn scan_directory(
    directory: &Path,
    file_count: &mut u64,
    total_size: &mut u64,
    scanned: &mut usize,
) -> io::Result<()> {
    let entries = match fs::read_dir(directory) {
        Ok(value) => value,
        Err(error) if error.kind() == io::ErrorKind::PermissionDenied => return Ok(()),
        Err(error) => return Err(error),
    };
    for entry in entries {
        if *scanned >= MAX_SCAN_ENTRIES {
            return Ok(());
        }
        *scanned += 1;
        let entry = match entry {
            Ok(value) => value,
            Err(error) if error.kind() == io::ErrorKind::PermissionDenied => continue,
            Err(error) => return Err(error),
        };
        let file_type = match entry.file_type() {
            Ok(value) => value,
            Err(error) if error.kind() == io::ErrorKind::PermissionDenied => continue,
            Err(error) => return Err(error),
        };
        if file_type.is_file() {
            *file_count += 1;
            if let Ok(metadata) = entry.metadata() {
                *total_size += metadata.len();
            }
        } else if file_type.is_dir() {
            scan_directory(&entry.path(), file_count, total_size, scanned)?;
        }
    }
    Ok(())
}

fn probe_directory(directory: &Path, required: &[&str], label: &str) -> ModelProbe {
    let mut probe = ModelProbe {
        state: "unknown".to_string(),
        destination: util::to_utf8(directory),
        detail: String::new(),
    };
    if directory.as_os_str().is_empty() {
        probe.detail = "未设置模型路径".to_string();
        return probe;
    }

    match fs::metadata(directory) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            probe.state = "missing".to_string();
            probe.detail = "目录不存在".to_string();
            return probe;
        }
        Err(error) => {
            probe.state = "error".to_string();
            probe.detail = format!("无法访问目录：{error}");
            return probe;
        }
        Ok(metadata) if !metadata.is_dir() => {
            probe.state = "missing".to_string();
            probe.detail = "路径不是目录".to_string();
            return probe;
        }
        Ok(_) => {}
    }

    for name in required {
        if !directory.join(name).is_file() {
            probe.state = "missing".to_string();
            probe.detail = format!("缺少 {name}");
            return probe;
        }
    }

    let mut file_count = 0u64;
    let mut total_size = 0u64;
    let mut scanned = 0usize;
    if let Err(error) = scan_directory(directory, &mut file_count, &mut total_size, &mut scanned) {
        probe.state = "error".to_string();
        probe.detail = format!("无法读取目录：{error}");
        return probe;
    }

    probe.state = "ready".to_string();
    probe.detail = format!(
        "{} │ {} 个文件 │ {}",
        label,
        file_count,
        util::human_bytes(total_size)
    );
    if scanned >= MAX_SCAN_ENTRIES {
        probe.detail.push_str(" │ 已截断");
    }
    probe
}

fn contains_model_file(directory: &Path) -> bool {
    fn scan(directory: &Path, scanned: &mut usize) -> bool {
        let entries = match fs::read_dir(directory) {
            Ok(value) => value,
            Err(_) => return false,
        };
        for entry in entries {
            if *scanned >= MAX_SCAN_ENTRIES {
                return false;
            }
            *scanned += 1;
            let Ok(entry) = entry else { continue };
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            if file_type.is_file() {
                if is_model_weight(&entry.path()) {
                    return true;
                }
            } else if file_type.is_dir() && scan(&entry.path(), scanned) {
                return true;
            }
        }
        false
    }
    let mut scanned = 0usize;
    scan(directory, &mut scanned)
}

impl ModelScanner {
    pub fn new(server_dir: PathBuf, env: BTreeMap<String, String>) -> Self {
        Self { server_dir, env }
    }

    pub fn data_dir(&self) -> PathBuf {
        self.env_path("AGENT_DATA_DIR", self.server_dir.join("data"))
    }

    fn env_path(&self, key: &str, fallback: PathBuf) -> PathBuf {
        match self.env.get(key) {
            Some(value) if !value.is_empty() => {
                let path = PathBuf::from(value);
                if path.is_absolute() {
                    path
                } else {
                    self.server_dir.join(path)
                }
            }
            _ => fallback,
        }
    }

    #[allow(dead_code)]
    pub fn memory(&self) -> ModelProbe {
        let directory = self.env_path(
            "MEMORY_GATE_CACHE_DIR",
            self.data_dir().join(".cache").join("memory-embeddings"),
        );
        let mut probe = probe_directory(&directory, &["config.json"], "BGE");
        if probe.state == "missing" && contains_model_file(&directory) {
            probe = probe_directory(&directory, &[], "BGE");
        }
        if probe.state == "ready" && !contains_model_file(&directory) {
            probe.state = "missing".to_string();
            probe.detail = "缺少模型权重文件".to_string();
        }
        probe
    }

    pub fn flux(&self) -> ModelProbe {
        let directory = self.env_path(
            "IMAGE_MODEL_PATH",
            self.data_dir().join(".cache").join("flux"),
        );
        let mut probe = probe_directory(&directory, &["model_index.json"], "FLUX");
        if probe.state == "missing" && contains_model_file(&directory) {
            probe = probe_directory(&directory, &[], "FLUX");
        }
        if probe.state == "ready" && !contains_model_file(&directory) {
            probe.state = "missing".to_string();
            probe.detail = "缺少模型权重文件".to_string();
        }
        probe
    }

    pub fn asr(&self) -> ModelProbe {
        let directory = self.env_path(
            "VOICE_ASR_MODEL_PATH",
            self.data_dir()
                .join(".cache")
                .join("voice-models")
                .join("faster-whisper-large-v3-turbo-ct2"),
        );
        probe_directory(
            &directory,
            &["model.bin", "config.json", "tokenizer.json"],
            "ASR",
        )
    }

    pub fn tts(&self) -> ModelProbe {
        let directory = self.env_path(
            "VOICE_TTS_MODEL_PATH",
            self.data_dir()
                .join(".cache")
                .join("voice-models")
                .join("OmniVoice"),
        );
        let mut probe = probe_directory(&directory, &["config.json"], "TTS");
        if probe.state == "missing" && contains_model_file(&directory) {
            probe = probe_directory(&directory, &[], "TTS");
        }
        if probe.state == "ready" && !contains_model_file(&directory) {
            probe.state = "missing".to_string();
            probe.detail = "缺少模型权重文件".to_string();
        }
        probe
    }
}
