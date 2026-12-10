use crate::db::Db;
use std::path::Path;

pub(crate) fn migrate_subtitles_to_plain(app_data: &Path, db: &Db) {
    let conn = db.0.lock().unwrap();
    let has_col: bool = conn
        .prepare("SELECT 1 FROM pragma_table_info('media') WHERE name='subtitle_path'")
        .and_then(|mut s| s.exists([]))
        .unwrap_or(false);
    if !has_col { return; }
    let app_data_str = app_data.to_string_lossy();
    let db_path = app_data.join("collector.sqlite");
    let bak = app_data.join("collector.sqlite.bak");
    if !bak.exists() { let _ = std::fs::copy(&db_path, &bak); }
    let rows: Vec<(String, String, String, String)> = {
        let mut stmt = match conn.prepare(
            "SELECT category, category_path, title, subtitle_path FROM media \
             WHERE subtitle_path IS NOT NULL AND trim(subtitle_path) <> ''") {
            Ok(s) => s, Err(e) => { eprintln!("[migrate] prepare 失败: {e}"); return; }
        };
        let mapped = stmt.query_map([], |r| Ok((
            r.get::<_, String>(0)?, r.get::<_, String>(1)?,
            r.get::<_, String>(2)?, r.get::<_, String>(3)?,
        )));
        match mapped {
            Ok(it) => it.filter_map(|x| x.ok()).collect(),
            Err(e) => { eprintln!("[migrate] query 失败: {e}"); return; }
        }
    };
    let mut moved = 0usize;
    for (category, cpath, title, rel) in &rows {
        let src = crate::library::paths::appdata_to_absolute(rel, &app_data_str);
        let dst = crate::library::paths::subtitle_abs_path(&app_data_str, category, cpath, title);
        if src == dst { continue; }
        if !std::path::Path::new(&src).is_file() { continue; }
        if let Some(parent) = std::path::Path::new(&dst).parent() {
            if std::fs::create_dir_all(parent).is_err() { eprintln!("[migrate] 建目录失败: {dst}"); continue; }
        }
        match std::fs::rename(&src, &dst) {
            Ok(_) => moved += 1,
            Err(e) => eprintln!("[migrate] 移动失败 {src} -> {dst}: {e}"),
        }
    }
    if let Err(e) = conn.execute("ALTER TABLE media DROP COLUMN subtitle_path", []) {
        eprintln!("[migrate] DROP COLUMN 失败: {e}");
    } else {
        eprintln!("[migrate] 完成：归位 {moved} 条字幕，已删除 subtitle_path 列");
    }
}

/// 启动幂等迁移：把 covers/ 根下扁平封面按前缀移入子目录（cover_/tmdb_→media）。
/// 并更新 DB cover_path。已在子目录/已迁移的跳过；失败记日志跳过，不中断启动。
pub(crate) fn migrate_covers_to_subdirs(app_data: &Path, db: &Db) {
    let covers = app_data.join("covers");
    let rd = match std::fs::read_dir(&covers) { Ok(r) => r, Err(_) => return };
    for e in rd.filter_map(|e| e.ok()) {
        let p = e.path();
        if !p.is_file() { continue; } // 跳过 media/comic/game 子目录
        let name = match p.file_name().and_then(|s| s.to_str()) { Some(n) => n.to_string(), None => continue };
        let sub = if name.starts_with("cover_") || name.starts_with("tmdb_") { "media" }
                  else { continue };
        let dest_dir = covers.join(sub);
        if std::fs::create_dir_all(&dest_dir).is_err() { continue; }
        let dest = dest_dir.join(&name);
        if std::fs::rename(&p, &dest).is_err() { continue; }
        let old_rel = format!("covers/{name}");
        let new_rel = format!("covers/{sub}/{name}");
        if let Ok(conn) = db.0.lock() {
            let _ = conn.execute("UPDATE media SET cover_path=?1 WHERE cover_path=?2", rusqlite::params![new_rel, old_rel]);
        }
    }
}

/// seed 里随包字幕（docs/subtitles 的原样拷贝）所在的子目录，由 `release_seed_subtitles` 校准后
/// 写入字幕库，不随 `release_seed_if_empty` 原样复制。
pub(crate) const SEED_SUBTITLES_DIR: &str = "subtitles-src";
/// 字幕库里记录「上次释放的随包字幕指纹」的文件。
const SEED_SUBTITLES_STAMP: &str = ".seed-stamp";

/// 首启释放：若用户数据目录无 collector.sqlite，则把 bundled seed（数据库+covers）
/// 递归复制到 app_data。已存在则跳过（不覆盖用户数据）。seed 缺失（如无 bundle）静默跳过。
/// 顶层 collector.sqlite 放到最后、先写 .tmp 再改名：复制中途退出时不会留下「库已存在但
/// 封面不全」的半成品，下次启动会重新释放。字幕不在这里处理，见 `release_seed_subtitles`。
pub(crate) fn release_seed_if_empty(seed: &Path, app_data: &Path) {
    const DB_NAME: &str = "collector.sqlite";
    if app_data.join(DB_NAME).exists() {
        return; // 已有数据，不覆盖
    }
    if !seed.exists() { return; }
    fn copy_dir(src: &Path, dst: &Path, skip: &[&str]) -> std::io::Result<()> {
        std::fs::create_dir_all(dst)?;
        for e in std::fs::read_dir(src)? {
            let e = e?;
            if skip.iter().any(|s| e.file_name() == *s) { continue; }
            let p = e.path(); let d = dst.join(e.file_name());
            if p.is_dir() { copy_dir(&p, &d, &[])?; } else { std::fs::copy(&p, &d)?; }
        }
        Ok(())
    }
    let res = copy_dir(seed, app_data, &[DB_NAME, SEED_SUBTITLES_DIR]).and_then(|_| {
        let src = seed.join(DB_NAME);
        if !src.exists() { return Ok(()); }
        let tmp = app_data.join(format!("{DB_NAME}.tmp"));
        std::fs::copy(&src, &tmp)?;
        std::fs::rename(&tmp, app_data.join(DB_NAME))
    });
    if let Err(e) = res {
        eprintln!("[seed] 释放失败: {e}");
    }
}

/// 把随包字幕（打包时的 docs/subtitles，手工校对的原稿）校准后写入字幕库 app_data/subtitles，
/// 与工具箱「开始校准」同一套逻辑、同样的相对路径，同名文件覆盖。
/// `stamp` 是编译时算出的指纹（原稿内容 + 校准代码，见 build.rs），释放成功后记在字幕库的
/// `.seed-stamp` 里：指纹没变就什么都不做，所以全新安装的首次启动、以及装上带了新字幕（或新
/// 校准规则）的版本后的第一次启动各释放一次。中途退出或写入失败不记指纹，下次启动重来。
/// `src` 不存在（如开发机上已清理掉 target 里的 seed 副本）时跳过。
pub(crate) fn release_seed_subtitles(src: &Path, app_data: &Path, stamp: &str) {
    if !src.is_dir() { return; }
    let out = app_data.join("subtitles");
    let stamp_file = out.join(SEED_SUBTITLES_STAMP);
    if std::fs::read_to_string(&stamp_file).is_ok_and(|s| s.trim() == stamp) {
        return;
    }
    // 各文件互不相干，按 CPU 核数并行：1328 个字幕在 4 核机器上约 8 秒（优化编译实测）。
    use rayon::prelude::*;
    let files = crate::normalize::list_ass_files(src);
    let res = files
        .par_iter()
        .try_for_each(|p| {
            crate::normalize::normalize_one(src, &out, p, &[]).map(|_| ()).map_err(|e| e.to_string())
        })
        .and_then(|_| {
            std::fs::create_dir_all(&out).map_err(|e| e.to_string())?;
            std::fs::write(&stamp_file, stamp).map_err(|e| e.to_string())?;
            Ok(files.len())
        });
    match res {
        Ok(n) => eprintln!("[seed] 已释放随包字幕 {n} 个"),
        Err(e) => eprintln!("[seed] 释放随包字幕失败: {e}"),
    }
}

#[cfg(test)]
mod tests {
    use super::{migrate_covers_to_subdirs, migrate_subtitles_to_plain, release_seed_if_empty, release_seed_subtitles};
    use crate::db::Db;

    #[test]
    fn migrate_moves_hash_subs_and_drops_column() {
        use std::fs;
        let tmp = tempfile::tempdir().unwrap();
        let app_data = tmp.path();
        fs::create_dir_all(app_data.join("subtitles")).unwrap();
        let db_path = app_data.join("collector.sqlite");
        {
            let conn = rusqlite::Connection::open(&db_path).unwrap();
            conn.execute_batch("CREATE TABLE media (id INTEGER PRIMARY KEY AUTOINCREMENT, category TEXT, category_path TEXT, title TEXT, description TEXT, subtitle_path TEXT, cover_path TEXT, UNIQUE(category_path,title));").unwrap();
            conn.execute("INSERT INTO media (category,category_path,title,subtitle_path) VALUES ('电影','科幻','星战','subtitles/sub_abc.ass')", []).unwrap();
        }
        fs::write(app_data.join("subtitles/sub_abc.ass"), "x").unwrap();
        let db = crate::db::Db::open(&db_path).unwrap();
        migrate_subtitles_to_plain(app_data, &db);
        assert!(app_data.join("subtitles/电影/科幻/星战.ass").is_file());
        assert!(!app_data.join("subtitles/sub_abc.ass").exists());
        let conn = db.0.lock().unwrap();
        let has: bool = conn.prepare("SELECT 1 FROM pragma_table_info('media') WHERE name='subtitle_path'")
            .and_then(|mut s| s.exists([])).unwrap_or(false);
        assert!(!has);
        assert!(app_data.join("collector.sqlite.bak").exists());
    }

    #[test]
    fn migrate_covers_moves_by_prefix_and_updates_db() {
        let tmp = tempfile::tempdir().unwrap();
        let app_data = tmp.path();
        let covers = app_data.join("covers");
        std::fs::create_dir_all(&covers).unwrap();
        // 扁平封面文件
        std::fs::write(covers.join("cover_aaa.jpg"), b"x").unwrap();
        std::fs::write(covers.join("tmdb_bbb.jpg"), b"x").unwrap();
        let db = Db::open_in_memory().unwrap();
        {
            let c = db.0.lock().unwrap();
            c.execute("INSERT INTO media(category,category_path,title,cover_path) VALUES('电影','电影','A','covers/cover_aaa.jpg')", []).unwrap();
            c.execute("INSERT INTO media(category,category_path,title,cover_path) VALUES('电影','电影','B','covers/tmdb_bbb.jpg')", []).unwrap();
        }
        migrate_covers_to_subdirs(app_data, &db);
        // 文件移到子目录
        assert!(covers.join("media/cover_aaa.jpg").is_file());
        assert!(covers.join("media/tmdb_bbb.jpg").is_file());
        assert!(!covers.join("cover_aaa.jpg").exists());
        // DB 更新
        let c = db.0.lock().unwrap();
        let a: String = c.query_row("SELECT cover_path FROM media WHERE title='A'", [], |r| r.get(0)).unwrap();
        assert_eq!(a, "covers/media/cover_aaa.jpg");
        drop(c);
        // 幂等重跑不报错、不重复
        migrate_covers_to_subdirs(app_data, &db);
        assert!(covers.join("media/cover_aaa.jpg").is_file());
    }

    #[test]
    fn release_seed_copies_all_and_db_last() {
        use std::fs;
        let tmp = tempfile::tempdir().unwrap();
        let seed = tmp.path().join("seed");
        let app = tmp.path().join("app");
        fs::create_dir_all(seed.join("covers/a")).unwrap();
        fs::write(seed.join("covers/a/x.jpg"), "img").unwrap();
        fs::write(seed.join("collector.sqlite"), "db").unwrap();
        release_seed_if_empty(&seed, &app);
        assert_eq!(fs::read_to_string(app.join("covers/a/x.jpg")).unwrap(), "img");
        assert_eq!(fs::read_to_string(app.join("collector.sqlite")).unwrap(), "db");
        assert!(!app.join("collector.sqlite.tmp").exists());
        // 已有数据库 → 不覆盖
        fs::write(app.join("collector.sqlite"), "user").unwrap();
        release_seed_if_empty(&seed, &app);
        assert_eq!(fs::read_to_string(app.join("collector.sqlite")).unwrap(), "user");
    }

    #[test]
    fn release_seed_does_not_copy_subtitle_sources() {
        use std::fs;
        let tmp = tempfile::tempdir().unwrap();
        let seed = tmp.path().join("seed");
        let app = tmp.path().join("app");
        fs::create_dir_all(seed.join("subtitles-src/电影")).unwrap();
        fs::write(seed.join("subtitles-src/电影/a.ass"), "raw").unwrap();
        fs::write(seed.join("collector.sqlite"), "db").unwrap();
        release_seed_if_empty(&seed, &app);
        assert!(app.join("collector.sqlite").is_file());
        assert!(!app.join("subtitles-src").exists());
        assert!(!app.join("subtitles").exists());
    }

    const RAW_ASS: &str = "[Script Info]\nTitle: t\n\n[V4+ Styles]\nFormat: Name, Fontname, Fontsize\nStyle: Default,Arial,20\n\n[Events]\nFormat: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\nDialogue: 0,0:00:01.00,0:00:02.00,Default,,0,0,0,,你好\n";

    #[test]
    fn release_seed_subtitles_normalizes_into_library_once_per_stamp() {
        use std::fs;
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("seed/subtitles-src");
        let app = tmp.path().join("app");
        fs::create_dir_all(src.join("电影/科幻")).unwrap();
        fs::write(src.join("电影/科幻/星战.ass"), RAW_ASS).unwrap();
        let out = app.join("subtitles/电影/科幻/星战.ass");
        let expected = crate::normalize::subtitle::format_ass(RAW_ASS, &[]).0;

        // 首次：校准后写入字幕库（不是原样复制），并记下指纹
        release_seed_subtitles(&src, &app, "v1");
        assert_eq!(fs::read_to_string(&out).unwrap(), expected);
        assert_ne!(expected, RAW_ASS);
        assert_eq!(fs::read_to_string(app.join("subtitles/.seed-stamp")).unwrap(), "v1");

        // 指纹没变：不再动字幕库（本机重新校准过的文件不被覆盖）
        fs::write(&out, "local").unwrap();
        release_seed_subtitles(&src, &app, "v1");
        assert_eq!(fs::read_to_string(&out).unwrap(), "local");

        // 新版本带了新字幕（指纹变了）：重新释放，同名覆盖，字幕库里别的文件不动
        fs::write(app.join("subtitles/电影/自己的.ass"), "mine").unwrap();
        release_seed_subtitles(&src, &app, "v2");
        assert_eq!(fs::read_to_string(&out).unwrap(), expected);
        assert_eq!(fs::read_to_string(app.join("subtitles/电影/自己的.ass")).unwrap(), "mine");
        assert_eq!(fs::read_to_string(app.join("subtitles/.seed-stamp")).unwrap(), "v2");
    }

    #[test]
    fn release_seed_subtitles_skips_when_bundle_has_none() {
        let tmp = tempfile::tempdir().unwrap();
        let app = tmp.path().join("app");
        release_seed_subtitles(&tmp.path().join("seed/subtitles-src"), &app, "v1");
        assert!(!app.join("subtitles").exists());
    }
}
