//! 封面命令：裁剪导入、删除封面文件、影视编辑框的 TMDB「自动抓取」。
use crate::db::Db;
use crate::error::AppResult;
use crate::settings::Service;

/// kind → 封面存放子目录（comic/game 各自子目录，其余归 media）。
pub fn cover_subdir(kind: &str) -> &'static str {
    match kind {
        "comic" => "comic",
        "game" => "game",
        _ => "media",
    }
}

/// 按裁剪矩形 (x,y,w,h) 从原图生成标准海报（500×750 JPEG q85，与自动抓取一致），
/// 存入 <app_data>/covers，返回相对路径 covers/xxx（磁盘仍写绝对位置）。
#[tauri::command(rename_all = "camelCase")]
pub fn import_cover_cropped(
    app: tauri::AppHandle,
    src_image: String,
    x: u32,
    y: u32,
    w: u32,
    h: u32,
    kind: String,
) -> AppResult<String> {
    let app_data = crate::util::app_data_dir(&app)?;
    let sub = cover_subdir(&kind);
    let covers = app_data.join("covers").join(sub);
    let bytes = std::fs::read(&src_image)
        .map_err(|e| crate::error::AppError::Other(format!("read cover source: {e}")))?;
    let cover = crate::poster::image_proc::crop_to_cover(&bytes, x, y, w, h)?;
    let abs = crate::poster::image_proc::save_cover(&covers, &cover, "cover_")?;
    // 返回绝对路径供前端 convertFileSrc 预览显示；保存时 media_update 会转相对存库。
    Ok(abs)
}

/// 删除封面文件。仅删 <app_data>/covers/ 内且已无任何条目引用的文件；
/// 目录外、不存在或仍被引用（如同季其他集共用）时静默跳过，不误删、不报错。
#[tauri::command(rename_all = "camelCase")]
pub fn delete_cover_file(app: tauri::AppHandle, db: tauri::State<Db>, path: String) -> AppResult<()> {
    let app_data = crate::util::app_data_dir(&app)?;
    crate::data::maintenance::delete_cover_file_impl(&app_data, &db, &path)?;
    Ok(())
}

/// 单组封面抓取：按 MediaQuery 联 TMDB 搜索、下载、处理并保存，返回相对封面路径。
pub fn fetch_cover(
    q: &crate::poster::parse::MediaQuery,
    key: &str,
    covers: &std::path::Path,
    app_data: &str,
) -> Result<String, String> {
    let mut hit = crate::poster::tmdb::search(&q.name, q.kind, q.year, key)
        .map_err(|e| format!("网络错误: {e}"))?;
    // 动漫：先按 movie（剧场版）搜，未命中 fallback 搜 tv（TV 动画）
    if hit.is_none() && q.is_anime {
        hit = crate::poster::tmdb::search(&q.name, crate::poster::parse::MediaKind::Tv, q.year, key)
            .map_err(|e| format!("网络错误: {e}"))?;
    }
    // 副标题降级：完整名未命中时，用冒号前主名再搜一遍（含动漫 fallback）
    if hit.is_none() {
        if let Some(alt) = &q.alt_name {
            hit = crate::poster::tmdb::search(alt, q.kind, q.year, key)
                .map_err(|e| format!("网络错误: {e}"))?;
            if hit.is_none() && q.is_anime {
                hit = crate::poster::tmdb::search(alt, crate::poster::parse::MediaKind::Tv, q.year, key)
                    .map_err(|e| format!("网络错误: {e}"))?;
            }
            // 降级命中年份校验：条目有年份且命中年份存在时须 ±1，否则视为未命中，
            // 防止主名搜到同系列错年份的片（如 非常人贩：重启之战 误配 2002 初代）
            if let Some(h) = &hit {
                if let (Some(y), Some(hy)) = (q.year, h.year) {
                    if (y as i64 - hy as i64).abs() > 1 {
                        hit = None;
                    }
                }
            }
        }
    }
    let hit = match hit {
        Some(h) => h,
        None => return Err("搜索无结果".into()),
    };
    let poster_path = if let (crate::poster::parse::MediaKind::Tv, Some(season)) = (q.kind, q.season) {
        match crate::poster::tmdb::season_poster(hit.id, season, key) {
            Ok(Some(p)) => Some(p),
            _ => hit.poster_path.clone(),
        }
    } else {
        hit.poster_path.clone()
    };
    let poster_path = poster_path.ok_or_else(|| "无海报".to_string())?;
    std::thread::sleep(std::time::Duration::from_millis(250));
    let bytes = crate::poster::tmdb::download(&poster_path).map_err(|e| format!("网络错误: {e}"))?;
    let cover = crate::poster::image_proc::to_cover(&bytes).map_err(|e| format!("图片处理失败: {e}"))?;
    let path = crate::poster::image_proc::save_cover(covers, &cover, "tmdb_").map_err(|e| format!("图片处理失败: {e}"))?;
    Ok(crate::library::paths::appdata_to_relative(&path, app_data))
}

/// 失败组改名建议：对失败组用多标点分词生成候选，逐个联 TMDB 探测，年份校验后
/// 取最匹配的单个候选名（候选按长度降序，最长=最接近完整片名）。不改库，仅供参考。
pub fn suggest(
    q: &crate::poster::parse::MediaQuery,
    reason: &str,
    key: &str,
) -> (Option<String>, String) {
    // 剧集季无海报：回退整剧，属可接受，不建议改名
    if q.kind == crate::poster::parse::MediaKind::Tv && q.season.is_some() && reason == "无海报" {
        return (None, "该季 TMDB 无独立海报，将回退整剧海报（可接受）".to_string());
    }
    // 多标点分词生成候选（越长越靠前）
    let cands = crate::poster::parse::suggest_candidates(&q.name);
    for cand in &cands {
        if cand == &q.name {
            continue; // 完整原名已在主流程搜过，跳过
        }
        let kinds = if q.is_anime {
            vec![crate::poster::parse::MediaKind::Movie, crate::poster::parse::MediaKind::Tv]
        } else {
            vec![q.kind]
        };
        for k in kinds {
            if let Ok(Some(hit)) = crate::poster::tmdb::search_detailed(cand, k, q.year, key) {
                if let (Some(y), Some(hy)) = (q.year, hit.year) {
                    if (y as i64 - hy as i64).abs() <= 1 && !hit.title.is_empty() {
                        // 取第一个通过年份校验的命中（最长候选优先）作为最匹配建议
                        return (Some(hit.title), "译名/名称与 TMDB 不符，改为此名可命中".to_string());
                    }
                }
            }
        }
    }
    (None, "未找到可靠候选，请手动查证官方译名，或用编辑封面手动上传".to_string())
}

/// 影视编辑框「自动抓取」：按当前分类/目录/标题联 TMDB 抓一张海报，存到 covers/media，
/// 返回封面绝对路径供抽屉预览。不改库：和「选择图片」一样，保存时才写入 cover_path。
/// 失败时返回带改名建议的错误信息。
#[tauri::command(rename_all = "camelCase")]
pub async fn fetch_poster_for(
    app: tauri::AppHandle,
    db: tauri::State<'_, Db>,
    category: String,
    category_path: String,
    title: String,
) -> AppResult<String> {
    let api_key = crate::settings::get(&db, Service::Tmdb.setting_key())?
        .filter(|k| !k.trim().is_empty())
        .ok_or_else(|| crate::error::AppError::Invalid("请先在「设置 → 服务管理」中填写 TMDB API Key".into()))?;
    if title.trim().is_empty() {
        return Err(crate::error::AppError::Invalid("请先填写标题".into()));
    }
    let app_data = crate::util::app_data_dir(&app)?;
    let covers = app_data.join("covers").join("media");
    let app_data_s = app_data.to_string_lossy().into_owned();

    tauri::async_runtime::spawn_blocking(move || -> AppResult<String> {
        let q = crate::poster::parse::parse_query(&category, &category_path, &title);
        match fetch_cover(&q, &api_key, &covers, &app_data_s) {
            Ok(rel) => Ok(crate::library::paths::appdata_to_absolute(&rel, &app_data_s)),
            Err(reason) => {
                let (name, note) = suggest(&q, &reason, &api_key);
                Err(crate::error::AppError::Other(crate::poster::failure_message(&reason, name.as_deref(), &note)))
            }
        }
    })
    .await
    .map_err(|e| crate::error::AppError::Other(format!("join: {e}")))?
}
