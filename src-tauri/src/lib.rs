mod comic;
mod data;
mod db;
mod error;
mod launcher;
mod library;
mod normalize;
mod player;
mod poster;
mod settings;
mod util;

use db::Db;
use tauri::{Emitter, Manager};

/// 后台数据初始化结果：未设置 = 进行中；Ok = 就绪；Err = 失败原因。
static INIT_STATE: std::sync::OnceLock<Result<(), String>> = std::sync::OnceLock::new();

/// 首启释放 seed、随包字幕有更新时释放进字幕库、打开数据库并迁移，最后把 Db 注册为托管状态。
fn init_data(app: &tauri::AppHandle, dir: &std::path::Path, seed: Option<&std::path::Path>) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("创建数据目录失败：{e}"))?;
    if let Some(seed) = seed {
        data::migrate::release_seed_if_empty(seed, dir);
        // 指纹由 build.rs 在编译时算出（docs/subtitles 的内容 + 校准代码）。
        data::migrate::release_seed_subtitles(
            &seed.join(data::migrate::SEED_SUBTITLES_DIR),
            dir,
            env!("COLLECTOR_SUBTITLE_STAMP"),
        );
    }
    std::fs::create_dir_all(dir.join("covers")).ok();
    std::fs::create_dir_all(dir.join("subtitles")).ok();
    // 预建 video_cache 目录（HLS 段/playlist 写入此处，由自定义 `hls://` 协议 handler 读）
    std::fs::create_dir_all(dir.join("video_cache")).ok();
    let db = Db::open(&dir.join("collector.sqlite")).map_err(|e| format!("打开数据库失败：{e}"))?;
    data::migrate::migrate_subtitles_to_plain(dir, &db);
    data::migrate::migrate_covers_to_subdirs(dir, &db);
    app.manage(db);
    Ok(())
}

/// 前端轮询：Ok(false) 初始化中，Ok(true) 就绪，Err 初始化失败。
#[tauri::command]
fn app_ready() -> Result<bool, String> {
    match INIT_STATE.get() {
        None => Ok(false),
        Some(Ok(())) => Ok(true),
        Some(Err(e)) => Err(e.clone()),
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        // 自定义 URI 协议 `hls://`：hls.js 加载 HLS playlist 与段，见 player/hls_protocol.rs。
        .register_uri_scheme_protocol("hls", player::hls_protocol::handle)
        .setup(|app| {
            player::ffmpeg_paths::init();
            app.manage(player::PlayerState::default());
            // 数据初始化（首启释放 seed、校准随包字幕、打开数据库、迁移）放后台线程：
            // setup 在主线程上跑，同步做会卡住事件循环，窗口白屏数秒。
            // 前端先显示启动动画，轮询 app_ready / 监听 app-init 事件，就绪后再进入界面。
            let dir = app.path().app_data_dir().expect("app data dir");
            let seed = app.path().resource_dir().ok().map(|r| r.join("seed"));
            let handle = app.handle().clone();
            std::thread::spawn(move || {
                let res = init_data(&handle, &dir, seed.as_deref());
                if let Err(e) = &res { eprintln!("[init] {e}"); }
                let _ = INIT_STATE.set(res);
                let _ = handle.emit("app-init", ());
            });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            settings::commands::set_root,
            settings::commands::get_root,
            library::commands::list_media,
            comic::comic_pages,
            comic::comic_page_names,
            comic::comic_page,
            comic::comic_volumes,
            comic::comic_volume_cover,
            player::player_open,
            player::player_stop,
            player::cache_info,
            player::cache_clear,
            launcher::launch_game,
            normalize::normalize_subtitles,
            normalize::fill_subtitles,
            normalize::subtitle_output_dir,
            normalize::open_subtitle_output_dir,
            normalize::comic_archive::archive_comics,
            library::commands::media_update,
            library::folders::rename_folder,
            library::folders::move_folder,
            library::commands::media_create,
            library::commands::media_delete,
            library::commands::comic_update,
            library::commands::comic_delete,
            library::commands::game_update,
            library::commands::game_delete,
            poster::commands::import_cover_cropped,
            poster::commands::delete_cover_file,
            settings::commands::set_service_key,
            settings::commands::get_service_key,
            settings::commands::open_service_signup,
            settings::commands::get_subtitle_input_dir,
            settings::commands::set_subtitle_input_dir,
            poster::commands::fetch_poster_for,
            data::maintenance::db_reset,
            data::maintenance::clean_covers,
            data::transfer::category_export,
            data::transfer::category_import,
            normalize::read_subtitle_context,
            normalize::save_subtitle_edits,
            normalize::tag_subtitle_foreign,
            normalize::read_subtitle_dialogues,
            normalize::shift_subtitle_timeline,
            app_ready
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
