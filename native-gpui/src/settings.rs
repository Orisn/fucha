//! Private preferences for this frontend only. Never edits MDM's downloads.json.
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Default, Clone, Serialize, Deserialize)]
pub struct Preferences {
    pub directory: String,
    pub dark: bool,
    #[serde(default)]
    pub reduced_motion: bool,
}

fn file() -> Option<PathBuf> {
    Some(
        dirs::config_dir()?
            .join("fucha-gpui")
            .join("preferences.json"),
    )
}
impl Preferences {
    pub fn load() -> Result<Self, String> {
        let path = file().ok_or("找不到系统配置目录")?;
        let data = match std::fs::read(path) {
            Ok(data) => data,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(_) => return Err("无法读取原生端偏好，已使用默认值".into()),
        };
        let prefs: Self =
            serde_json::from_slice(&data).map_err(|_| "原生端偏好格式错误，已使用默认值")?;
        crate::model::check_dir(&prefs.directory)?;
        Ok(prefs)
    }
    pub fn save(&self) -> Result<(), String> {
        let path = file().ok_or("找不到系统配置目录")?;
        let dir = path.parent().ok_or("无效的配置路径")?;
        let fail = |_| "无法写入原生端偏好";
        std::fs::create_dir_all(dir).map_err(fail)?;
        let mut tmp = tempfile::NamedTempFile::new_in(dir).map_err(fail)?;
        serde_json::to_writer(&mut tmp, self).map_err(|_| "无法写入偏好")?;
        tmp.as_file().sync_all().map_err(fail)?;
        tmp.persist(path).map_err(|_| "无法保存原生端偏好")?;
        Ok(())
    }
}
