//! settings 表（键值）的读写。
use crate::db::Db;
use crate::error::{AppError, AppResult};
use rusqlite::params;

pub mod commands;

pub fn set(db: &Db, key: &str, value: &str) -> AppResult<()> {
    let conn = db.0.lock().unwrap();
    conn.execute(
        "INSERT INTO settings(key,value) VALUES(?1,?2)
         ON CONFLICT(key) DO UPDATE SET value=excluded.value",
        params![key, value],
    )
    .map_err(|e| AppError::Db(e.to_string()))?;
    Ok(())
}

pub fn get(db: &Db, key: &str) -> AppResult<Option<String>> {
    let conn = db.0.lock().unwrap();
    conn.query_row(
        "SELECT value FROM settings WHERE key=?1",
        params![key],
        |r| r.get(0),
    )
    .map(Some)
    .or_else(|e| match e {
        rusqlite::Error::QueryReturnedNoRows => Ok(None),
        other => Err(AppError::Db(other.to_string())),
    })
}

/// 设置 → 服务管理里的第三方服务。Key 存 settings 表，注册页网址固定在后端，
/// 前端只能选服务，不能传任意地址进来。
#[derive(Clone, Copy, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Service {
    /// TMDB：影视编辑框「自动抓取」海报
    Tmdb,
    /// 射手网(伪)：工具箱「下载字幕」
    Assrt,
}

impl Service {
    pub fn setting_key(self) -> &'static str {
        match self {
            Service::Tmdb => "tmdb_api_key",
            Service::Assrt => "assrt_api_key",
        }
    }
    pub fn signup_url(self) -> &'static str {
        match self {
            Service::Tmdb => "https://www.themoviedb.org/signup",
            Service::Assrt => "https://secure.assrt.net/user/register.xml",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn set_get_roundtrip() {
        let db = Db::open_in_memory().unwrap();
        assert_eq!(get(&db, "video_root").unwrap(), None);
        set(&db, "video_root", "/媒体/视频").unwrap();
        assert_eq!(
            get(&db, "video_root").unwrap().as_deref(),
            Some("/媒体/视频")
        );
    }
}
