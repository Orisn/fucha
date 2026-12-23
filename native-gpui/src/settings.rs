//! Private preferences for this frontend only. Never edits MDM's downloads.json.
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Clone, Serialize, Deserialize)]
pub struct Preferences {
    pub directory: String,
    pub dark: bool,
    #[serde(default)]
    pub reduced_motion: bool,
    #[serde(default = "default_auto_update")]
    pub auto_update: bool,
    #[serde(default)]
    pub browser_takeover: bool,
    /// Legacy opt-ins covered an already running window only; absence never enables cold wake.
    #[serde(default)]
    pub browser_wake_on_download: bool,
    #[serde(default)]
    pub background_keep_alive: bool,
    #[serde(default)]
    pub startup: bool,
}

fn default_auto_update() -> bool {
    true
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            directory: String::new(),
            dark: false,
            reduced_motion: false,
            auto_update: true,
            browser_takeover: false,
            browser_wake_on_download: false,
            background_keep_alive: false,
            startup: false,
        }
    }
}

fn file(owned: bool) -> Option<PathBuf> {
    Some(
        dirs::config_dir()?
            .join(if owned {
                "fucha-standalone-dev"
            } else {
                "fucha-gpui"
            })
            .join("preferences.json"),
    )
}
fn read_preferences(owned: bool) -> Result<Preferences, String> {
    let path = file(owned).ok_or("找不到系统配置目录")?;
    let data = match std::fs::read(path) {
        Ok(data) => data,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Preferences::default()),
        Err(_) => return Err("无法读取原生端偏好，已使用默认值".into()),
    };
    serde_json::from_slice(&data).map_err(|_| "原生端偏好格式错误，已使用默认值".into())
}

impl Preferences {
    pub fn browser_wake_allowed(&self) -> bool {
        self.browser_takeover && self.browser_wake_on_download
    }

    pub fn load() -> Result<Self, String> {
        let prefs = read_preferences(false)?;
        crate::model::check_dir(&prefs.directory)?;
        Ok(prefs)
    }

    pub fn load_auto_update() -> bool {
        read_preferences(false)
            .map(|prefs| prefs.auto_update)
            .unwrap_or(true)
    }

    pub fn save_auto_update(auto_update: bool) -> Result<(), String> {
        let mut prefs = read_preferences(false).unwrap_or_default();
        prefs.auto_update = auto_update;
        prefs.save()
    }
    pub fn load_owned() -> Result<Self, String> {
        let mut prefs = read_preferences(true)?;
        crate::model::check_dir(&prefs.directory)?;
        prefs.auto_update = cfg!(feature = "standalone-distribution") && prefs.auto_update;
        Ok(prefs)
    }
    pub fn save_owned(&self) -> Result<(), String> {
        self.save_in(true)
    }
    pub fn save(&self) -> Result<(), String> {
        self.save_in(false)
    }
    fn save_in(&self, owned: bool) -> Result<(), String> {
        let path = file(owned).ok_or("找不到系统配置目录")?;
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_preferences_enable_auto_update_by_default() {
        let prefs: Preferences = serde_json::from_str(r#"{"directory":"","dark":false}"#).unwrap();
        assert!(prefs.auto_update);
        assert!(!prefs.browser_takeover);
        assert!(!prefs.background_keep_alive);
        assert!(!prefs.startup);
        assert!(Preferences::default().auto_update);
        assert!(!Preferences::default().browser_takeover);
        assert!(!Preferences::default().background_keep_alive);
        assert!(!Preferences::default().startup);
        let accepted: Preferences =
            serde_json::from_str(r#"{"directory":"","dark":false,"auto_update":false}"#).unwrap();
        assert!(!accepted.auto_update);
        assert!(!accepted.background_keep_alive);
        assert!(!accepted.startup);

        let explicit: Preferences = serde_json::from_str(
            r#"{"directory":"","dark":false,"auto_update":false,"browser_takeover":true,"background_keep_alive":true,"startup":true}"#,
        )
        .unwrap();
        assert!(explicit.browser_takeover);
        assert!(!explicit.browser_wake_allowed());
        let mut chosen = explicit.clone();
        chosen.browser_wake_on_download = true;
        assert!(chosen.browser_wake_allowed());
        chosen.browser_takeover = false;
        assert!(!chosen.browser_wake_allowed());
        assert!(explicit.background_keep_alive);
        assert!(explicit.startup);
    }
}
