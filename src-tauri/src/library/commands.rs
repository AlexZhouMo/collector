//! 素材库条目命令：列出、增删改（影视 media 表；漫画 comic、游戏 game 表）。
use crate::db::Db;
use crate::error::AppResult;
use crate::library::model::{MediaItem, MediaKind};
use tauri::Manager;

#[tauri::command]
pub fn list_media(app: tauri::AppHandle, db: tauri::State<Db>, kind: String) -> AppResult<Vec<MediaItem>> {
    let k = MediaKind::from_kind_str(&kind)?;
    let mut items = crate::library::list_items(&db, k)?;
    let app_data = app
        .path()
        .app_data_dir()
        .ok()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_default();
    // 封面统一转绝对路径（DB 存相对 covers/...），前端 convertFileSrc 才能加载。
    for it in &mut items {
        if let Some(c) = &it.cover_path {
            it.cover_path = Some(crate::library::paths::appdata_to_absolute(c, &app_data));
        }
    }
    if matches!(k, MediaKind::Video) {
        for it in &mut items {
            let root = crate::settings::get(&db, crate::library::paths::video_root_key(&it.category))?
                .unwrap_or_default();
            let abs = crate::library::paths::video_abs_path(&root, &it.category_path, &it.title);
            it.playable = !abs.is_empty() && std::path::Path::new(&abs).is_file();
            it.video_path = abs;
        }
    } else {
        for it in &mut items {
            it.playable = true;
        }
    }
    Ok(items)
}

/// 用前端传的字段构造一个 video ScannedItem。
/// 视频文件路径不再入库，运行时由 root+category_path+title 拼接推导。
pub fn build_video_item(
    category: String,
    category_path: String,
    title: String,
    cover_path: Option<String>,
    description: Option<String>,
) -> crate::library::model::ScannedItem {
    crate::library::model::ScannedItem {
        category,
        category_path,
        title,
        cover_path,
        description,
    }
}

#[tauri::command(rename_all = "camelCase")]
#[allow(clippy::too_many_arguments)] // Tauri 命令的参数即前端传来的字段
pub fn media_update(
    app: tauri::AppHandle,
    db: tauri::State<Db>,
    id: i64,
    category: String,
    category_path: String,
    title: String,
    cover_path: Option<String>,
    description: Option<String>,
) -> AppResult<()> {
    let app_data = app.path().app_data_dir().ok()
        .map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
    // 读旧值（锁在块内释放，避免与 update_item 内部 lock 死锁）
    let old_meta: Option<(String, String, String)> = {
        let conn = db.0.lock().unwrap();
        conn.query_row(
            "SELECT category,category_path,title FROM media WHERE id=?1",
            rusqlite::params![id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        ).ok()
    };
    // 新推导目标（在 category/category_path/title 被 move 前算好）
    let new_sub = crate::library::paths::subtitle_abs_path(&app_data, &category, &category_path, &title);
    let rel_cover = cover_path.map(|c| crate::library::paths::appdata_to_relative(&c, &app_data));
    let it = build_video_item(category, category_path, title, rel_cover, description);
    crate::library::update_item(&db, id, &it)?;
    // 字幕单条跟随：旧推导路径 → 新推导路径（容错跳过）
    if let Some((oc, op, ot)) = old_meta {
        let src = crate::library::paths::subtitle_abs_path(&app_data, &oc, &op, &ot);
        if src != new_sub && std::path::Path::new(&src).is_file() {
            if let Some(p) = std::path::Path::new(&new_sub).parent() {
                let _ = std::fs::create_dir_all(p);
            }
            let _ = std::fs::rename(&src, &new_sub);
        }
    }
    Ok(())
}

#[tauri::command(rename_all = "camelCase")]
#[allow(clippy::too_many_arguments)] // Tauri 命令的参数即前端传来的字段
pub fn media_create(
    app: tauri::AppHandle,
    db: tauri::State<Db>,
    kind: String,
    category: String,
    category_path: String,
    title: String,
    cover_path: Option<String>,
    description: Option<String>,
) -> AppResult<i64> {
    let media_kind = MediaKind::from_kind_str(&kind)?;
    let app_data = app.path().app_data_dir().ok()
        .map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
    let rel_cover = cover_path.map(|c| crate::library::paths::appdata_to_relative(&c, &app_data));
    let it = build_video_item(category, category_path, title, rel_cover, description);
    crate::library::create_item(&db, media_kind, &it)
}

#[tauri::command]
pub fn media_delete(db: tauri::State<Db>, id: i64) -> AppResult<()> {
    crate::library::delete_item(&db, id)
}

/// 更新 comic/game 表单条记录（表名受控，非用户输入）。
pub fn update_media_kind_row(db: &Db, table: &str, id: i64, category_path: &str, title: &str, cover_path: Option<&str>, description: Option<&str>) -> AppResult<()> {
    let conn = db.0.lock().unwrap();
    conn.execute(
        &format!("UPDATE {table} SET category_path=?1,title=?2,cover_path=?3,description=?4 WHERE id=?5"),
        rusqlite::params![category_path, title, cover_path, description, id],
    ).map_err(|e| crate::error::AppError::Db(e.to_string()))?;
    Ok(())
}

/// 删除 comic/game 表单条记录（表名受控，非用户输入）。
pub fn delete_media_kind_row(db: &Db, table: &str, id: i64) -> AppResult<()> {
    db.0.lock().unwrap()
        .execute(&format!("DELETE FROM {table} WHERE id=?1"), rusqlite::params![id])
        .map_err(|e| crate::error::AppError::Db(e.to_string()))?;
    Ok(())
}

#[tauri::command(rename_all = "camelCase")]
pub fn comic_update(app: tauri::AppHandle, db: tauri::State<Db>, id: i64, category_path: String, title: String, cover_path: Option<String>, description: Option<String>) -> AppResult<()> {
    let app_data = app.path().app_data_dir().ok().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
    let rel_cover = cover_path.map(|c| crate::library::paths::appdata_to_relative(&c, &app_data));
    update_media_kind_row(&db, "comic", id, &category_path, &title, rel_cover.as_deref(), description.as_deref())
}

#[tauri::command]
pub fn comic_delete(db: tauri::State<Db>, id: i64) -> AppResult<()> {
    delete_media_kind_row(&db, "comic", id)
}

#[tauri::command(rename_all = "camelCase")]
pub fn game_update(app: tauri::AppHandle, db: tauri::State<Db>, id: i64, category_path: String, title: String, cover_path: Option<String>, description: Option<String>) -> AppResult<()> {
    let app_data = app.path().app_data_dir().ok().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
    let rel_cover = cover_path.map(|c| crate::library::paths::appdata_to_relative(&c, &app_data));
    update_media_kind_row(&db, "game", id, &category_path, &title, rel_cover.as_deref(), description.as_deref())
}

#[tauri::command]
pub fn game_delete(db: tauri::State<Db>, id: i64) -> AppResult<()> {
    delete_media_kind_row(&db, "game", id)
}

#[cfg(test)]
mod comic_command_tests {
    use super::*;

    #[test]
    fn comic_update_and_delete() {
        let db = Db::open_in_memory().unwrap();
        let id = {
            let c = db.0.lock().unwrap();
            c.execute("INSERT INTO comic(category,category_path,title,cover_path,description) VALUES('漫画','热血','海贼王',NULL,NULL)", []).unwrap();
            c.last_insert_rowid()
        };
        // update
        update_media_kind_row(&db, "comic", id, "热血", "海贼王改", Some("covers/comic/x.jpg"), Some("简介")).unwrap();
        {
            let c = db.0.lock().unwrap();
            let (t, cp): (String, String) = c.query_row("SELECT title,cover_path FROM comic WHERE id=?1", [id], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
            assert_eq!(t, "海贼王改");
            assert_eq!(cp, "covers/comic/x.jpg");
        }
        // delete
        delete_media_kind_row(&db, "comic", id).unwrap();
        let n: i64 = db.0.lock().unwrap().query_row("SELECT count(*) FROM comic WHERE id=?1", [id], |r| r.get(0)).unwrap();
        assert_eq!(n, 0);
    }
}
