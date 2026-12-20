//! Per-user Windows startup registration for the standalone edition.
//!
//! Only the exact stable root `fucha-gpui.exe --fucha-startup` command is owned. A foreign value
//! under our value name is never overwritten, and disable/uninstall never deletes a value that
//! does not match our exact command.
use crate::{
    standalone_distribution::STARTUP_FLAG,
    win_registry::{Registry, SystemRegistry},
};
use std::{
    fs,
    path::{Path, PathBuf},
};

pub const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
pub const RUN_VALUE: &str = "FuchaStandalone";

fn plain_path(path: &Path) -> String {
    let text = path.to_string_lossy();
    let trimmed = text
        .strip_prefix(r"\\?\UNC\")
        .map(|rest| format!(r"\\{rest}"));
    if let Some(rest) = trimmed {
        return rest;
    }
    text.strip_prefix(r"\\?\").unwrap_or(&text).to_string()
}

fn stable_gui(exe: &Path) -> Result<PathBuf, String> {
    let actual = fs::symlink_metadata(exe)
        .map_err(|error| format!("找不到开机启动入口 fucha-gpui.exe：{error}"))?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if actual.file_attributes() & 0x400 != 0 {
            return Err("拒绝使用重解析点作为开机启动入口".into());
        }
    }
    if !actual.is_file() || actual.file_type().is_symlink() {
        return Err("开机启动入口不是普通文件".into());
    }
    let exe = exe
        .canonicalize()
        .map_err(|error| format!("找不到开机启动入口 fucha-gpui.exe：{error}"))?;
    let name = exe
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default();
    if !name.eq_ignore_ascii_case("fucha-gpui.exe") {
        return Err("开机启动必须指向浮槎主程序 fucha-gpui.exe".into());
    }
    let plain = plain_path(&exe);
    if plain
        .replace('/', "\\")
        .split('\\')
        .any(|part| part.eq_ignore_ascii_case(".fucha-pairs"))
    {
        return Err("开机启动必须指向稳定根入口，不能指向 .fucha-pairs 版本目录".into());
    }
    Ok(exe)
}

pub fn startup_command(exe: &Path) -> Result<String, String> {
    let exe = stable_gui(exe)?;
    let text = plain_path(&exe);
    if text.contains('"') || text.chars().any(char::is_control) {
        return Err("开机启动路径包含无效字符".into());
    }
    Ok(format!("\"{text}\" {STARTUP_FLAG}"))
}

pub fn enable_at(exe: &Path, registry: &dyn Registry) -> Result<(), String> {
    let command = startup_command(exe)?;
    match registry.get(RUN_KEY, RUN_VALUE) {
        Ok(Some(existing)) if existing != command => {
            return Err(format!(
                "当前用户开机启动项 {RUN_VALUE} 已被其他程序占用；未覆盖"
            ));
        }
        Ok(_) => {}
        Err(error) => return Err(format!("无法检查开机启动项：{error}")),
    }
    registry
        .set(RUN_KEY, RUN_VALUE, &command)
        .map_err(|error| format!("无法写入开机启动项：{error}"))
}

pub fn disable_at(exe: &Path, registry: &dyn Registry) -> Result<(), String> {
    let command = startup_command(exe)?;
    match registry.get(RUN_KEY, RUN_VALUE) {
        Ok(Some(existing)) if existing == command => registry
            .delete_value(RUN_KEY, RUN_VALUE)
            .map_err(|error| format!("无法移除开机启动项：{error}")),
        Ok(_) => Ok(()),
        Err(error) => Err(format!("无法检查开机启动项：{error}")),
    }
}

pub fn uninstall_cleanup_at(exe: &Path, registry: &dyn Registry) -> Result<(), String> {
    disable_at(exe, registry)
}

fn runtime_stable_gui() -> Result<PathBuf, String> {
    let current = std::env::current_exe().map_err(|error| error.to_string())?;
    let install = crate::pair_updates::Install::locate(&current)
        .map_err(|error| format!("无法定位独立版稳定入口：{error}"))?;
    Ok(install.stable_gui())
}

pub fn enable() -> Result<(), String> {
    enable_at(&runtime_stable_gui()?, &SystemRegistry)
}

pub fn disable() -> Result<(), String> {
    disable_at(&runtime_stable_gui()?, &SystemRegistry)
}

pub fn uninstall_cleanup() -> Result<(), String> {
    uninstall_cleanup_at(&runtime_stable_gui()?, &SystemRegistry)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::win_registry::MemoryRegistry;

    fn fixture() -> (tempfile::TempDir, PathBuf) {
        let temp = tempfile::tempdir().unwrap();
        let exe = temp.path().join("fucha-gpui.exe");
        fs::write(&exe, b"test").unwrap();
        (temp, exe)
    }

    #[test]
    fn default_registry_has_no_startup_entry() {
        let registry = MemoryRegistry::new();
        assert_eq!(registry.get(RUN_KEY, RUN_VALUE).unwrap(), None);
    }

    #[test]
    fn startup_command_uses_quoted_stable_entry_and_flag() {
        let (_temp, exe) = fixture();
        let command = startup_command(&exe).unwrap();
        assert!(command.starts_with('"'));
        assert!(command.ends_with(&format!("\" {STARTUP_FLAG}")));
        assert!(command.to_ascii_lowercase().contains("fucha-gpui.exe"));
        assert!(!command.to_ascii_lowercase().contains(".fucha-pairs"));
    }

    #[test]
    fn startup_command_rejects_wrong_name_and_version_directory() {
        let temp = tempfile::tempdir().unwrap();
        let wrong = temp.path().join("other.exe");
        fs::write(&wrong, b"test").unwrap();
        assert!(startup_command(&wrong).is_err());

        let generation = temp.path().join(".fucha-pairs").join("a".repeat(64));
        fs::create_dir_all(&generation).unwrap();
        let nested = generation.join("fucha-gpui.exe");
        fs::write(&nested, b"test").unwrap();
        assert!(startup_command(&nested).is_err());
    }

    #[test]
    fn enable_and_disable_only_touch_the_exact_owned_value() {
        let (_temp, exe) = fixture();
        let command = startup_command(&exe).unwrap();
        let registry = MemoryRegistry::new();
        enable_at(&exe, &registry).unwrap();
        assert_eq!(
            registry.get(RUN_KEY, RUN_VALUE).unwrap().as_deref(),
            Some(command.as_str())
        );
        disable_at(&exe, &registry).unwrap();
        assert_eq!(registry.get(RUN_KEY, RUN_VALUE).unwrap(), None);
    }

    #[test]
    fn foreign_run_value_is_not_overwritten_or_deleted() {
        let (_temp, exe) = fixture();
        let foreign = r#""C:\Other\launcher.exe" --startup"#;
        let registry = MemoryRegistry::with(RUN_KEY, RUN_VALUE, foreign);
        assert!(enable_at(&exe, &registry).is_err());
        assert_eq!(
            registry.get(RUN_KEY, RUN_VALUE).unwrap().as_deref(),
            Some(foreign)
        );
        disable_at(&exe, &registry).unwrap();
        assert_eq!(
            registry.get(RUN_KEY, RUN_VALUE).unwrap().as_deref(),
            Some(foreign)
        );
    }

    #[test]
    fn replacement_value_is_left_untouched_on_disable_and_uninstall() {
        let (_temp, exe) = fixture();
        let registry = MemoryRegistry::new();
        enable_at(&exe, &registry).unwrap();
        let replacement = r#""C:\SomeoneElse\fucha-gpui.exe" --fucha-startup"#;
        registry.set(RUN_KEY, RUN_VALUE, replacement).unwrap();
        uninstall_cleanup_at(&exe, &registry).unwrap();
        assert_eq!(
            registry.get(RUN_KEY, RUN_VALUE).unwrap().as_deref(),
            Some(replacement)
        );
    }

    #[test]
    fn uninstall_removes_owned_value_and_preserves_other_apps() {
        let (_temp, exe) = fixture();
        let registry = MemoryRegistry::new();
        registry
            .set(RUN_KEY, "OtherApp", r#""C:\Other\app.exe" /startup"#)
            .unwrap();
        enable_at(&exe, &registry).unwrap();
        uninstall_cleanup_at(&exe, &registry).unwrap();
        assert_eq!(registry.get(RUN_KEY, RUN_VALUE).unwrap(), None);
        assert_eq!(
            registry.get(RUN_KEY, "OtherApp").unwrap().as_deref(),
            Some(r#""C:\Other\app.exe" /startup"#)
        );
    }
}
