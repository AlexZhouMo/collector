//! 设置相关命令：各素材根目录、服务管理里的 API Key 与注册页、字幕工具的输入目录。
use crate::db::Db;
use crate::error::AppResult;
use crate::settings::{self, Service};

#[tauri::command]
pub fn set_root(db: tauri::State<Db>, kind: String, path: String) -> AppResult<()> {
    settings::set(&db, &format!("{kind}_root"), &path)
}

#[tauri::command]
pub fn get_root(db: tauri::State<Db>, kind: String) -> AppResult<Option<String>> {
    settings::get(&db, &format!("{kind}_root"))
}

#[tauri::command]
pub fn set_service_key(db: tauri::State<Db>, service: Service, key: String) -> AppResult<()> {
    settings::set(&db, service.setting_key(), &key)
}

#[tauri::command]
pub fn get_service_key(db: tauri::State<Db>, service: Service) -> AppResult<Option<String>> {
    settings::get(&db, service.setting_key())
}

/// 用系统默认浏览器打开服务的注册页。
/// Windows 交给 explorer.exe，macOS 用 open，其它平台 xdg-open。
#[tauri::command]
pub fn open_service_signup(service: Service) -> AppResult<()> {
    #[cfg(target_os = "windows")]
    let prog = "explorer";
    #[cfg(target_os = "macos")]
    let prog = "open";
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    let prog = "xdg-open";
    // explorer.exe 成功时也常返回非 0，只在无法启动时报错
    std::process::Command::new(prog)
        .arg(service.signup_url())
        .spawn()
        .map_err(|e| crate::error::AppError::Other(format!("无法打开浏览器: {e}")))?;
    Ok(())
}

#[tauri::command(rename_all = "camelCase")]
pub fn get_subtitle_input_dir(db: tauri::State<Db>) -> AppResult<Option<String>> {
    settings::get(&db, "subtitle_input_dir")
}

#[tauri::command(rename_all = "camelCase")]
pub fn set_subtitle_input_dir(db: tauri::State<Db>, path: String) -> AppResult<()> {
    settings::set(&db, "subtitle_input_dir", &path)
}
