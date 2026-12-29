use serde::{Deserialize, Serialize};
use std::env;
use std::fs;
use std::io;
use std::path::PathBuf;

/// 应用持久化配置，仅在用户主动修改位置或偏好时写入 `%LOCALAPPDATA%\DevCapsule\config.json`。
/// 绝不写入 Windows 注册表自启项。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Config {
    pub x: i32,
    pub y: i32,
    pub has_saved_pos: bool,
    pub auto_hide_edge: bool,
    pub edge_side: String,
    pub pinned_topmost: bool,
    pub custom_junction_roots: Vec<String>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            x: 0,
            y: 0,
            has_saved_pos: false,
            auto_hide_edge: false,
            edge_side: "right".to_string(),
            pinned_topmost: true,
            custom_junction_roots: Vec::new(),
        }
    }
}

impl Config {
    pub fn config_dir() -> Option<PathBuf> {
        env::var_os("LOCALAPPDATA").map(|p| PathBuf::from(p).join("DevCapsule"))
    }

    pub fn config_path() -> Option<PathBuf> {
        Self::config_dir().map(|d| d.join("config.json"))
    }

    pub fn load() -> Self {
        let Some(path) = Self::config_path() else {
            return Self::default();
        };
        let Ok(raw) = fs::read_to_string(path) else {
            return Self::default();
        };
        Self::from_json_str(&raw).unwrap_or_default()
    }

    pub fn save(&self) -> io::Result<()> {
        let Some(dir) = Self::config_dir() else {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "未找到 LOCALAPPDATA 环境变量",
            ));
        };
        fs::create_dir_all(&dir)?;
        let path = dir.join("config.json");
        let tmp = dir.join("config.json.tmp");
        let json = self
            .to_json_string()
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        fs::write(&tmp, json.as_bytes())?;
        fs::rename(&tmp, &path)?;
        Ok(())
    }

    pub fn from_json_str(raw: &str) -> Result<Self, serde_json::Error> {
        serde_json::from_str(raw)
    }

    pub fn to_json_string(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string_pretty(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_config_values() {
        let cfg = Config::default();
        assert!(!cfg.has_saved_pos);
        assert!(!cfg.auto_hide_edge);
        assert!(cfg.pinned_topmost);
        assert_eq!(cfg.edge_side, "right");
        assert!(cfg.custom_junction_roots.is_empty());
    }

    #[test]
    fn config_roundtrip_json() {
        let cfg = Config {
            x: 1280,
            y: 42,
            has_saved_pos: true,
            auto_hide_edge: true,
            edge_side: "left".to_string(),
            pinned_topmost: true,
            custom_junction_roots: vec!["D:\\SampleWorkspace".to_string()],
        };
        let raw = cfg.to_json_string().expect("序列化失败");
        let parsed = Config::from_json_str(&raw).expect("反序列化失败");
        assert_eq!(cfg, parsed);
    }

    #[test]
    fn config_partial_json_uses_defaults() {
        let raw = r#"{"auto_hide_edge": true}"#;
        let parsed = Config::from_json_str(raw).expect("部分字段反序列化失败");
        assert!(parsed.auto_hide_edge);
        assert!(!parsed.has_saved_pos);
        assert_eq!(parsed.edge_side, "right");
        assert!(parsed.pinned_topmost);
    }
}
