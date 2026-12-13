import { invoke } from "@tauri-apps/api/core";

export interface MediaItem {
  id: number;
  category: string;
  category_path: string;
  title: string;
  cover_path: string | null;
  description: string | null;
  playable: boolean;
  video_path: string;
}

export interface PageInfo { name: string; w: number; h: number; }
export interface VolumeInfo { vol_no: number; label: string; zip_path: string; }

export interface SubIssue { line: number; kind: string; text: string; start: string; end: string; src_lines: number[]; }
export interface SubReport { file: string; issues: SubIssue[]; }
/** 设置 → 服务管理里的第三方服务（与后端 Service 枚举一致）。 */
export type Service = "tmdb" | "assrt";
export interface FillReport {
  total: number;
  existing: number;
  downloaded: string[];
  not_found: string[];
  failed: { file: string; reason: string }[];
  aborted: string | null;
}
export interface ContextLine { lineNo: number; start: string; end: string; text: string; isTarget: boolean; }
export interface ShiftReport { shifted: number; clamped: number; issues: SubIssue[]; }
export interface LineEdit { lineNo: number; start: string; end: string; text: string; deleted?: boolean; }

export interface ArchiveReport { manga: string; vol: string; status: string; pages: number; }

interface DbResetResult { media: number; comic: number; game: number; }
interface MissingCover { table: string; title: string; path: string; }
interface CleanCoversResult { deleted_orphans: number; missing: MissingCover[]; }
/** 可导入/导出的分类 key（与设置页 settings key 前缀一致） */
export type TransferKey = "video_movie" | "video_anime" | "video_tv" | "comic" | "game";
export interface ExportReport { rows: number; covers: number; subtitles: number; missing_files: string[]; }
export interface ImportReport {
  rows: number; covers: number; subtitles: number;
  first_id: number | null; last_id: number | null;
  renamed_covers: [string, string][];
}

export const api = {
  appReady: () => invoke<boolean>("app_ready"),
  setRoot: (kind: string, path: string) => invoke<void>("set_root", { kind, path }),
  getRoot: (kind: string) => invoke<string | null>("get_root", { kind }),
  listMedia: (kind: string) => invoke<MediaItem[]>("list_media", { kind }),
  comicVolumes: (categoryPath: string, title: string) =>
    invoke<VolumeInfo[]>("comic_volumes", { categoryPath, title }),
  comicVolumeCover: (zipPath: string) => invoke<string | null>("comic_volume_cover", { zipPath }),
  comicPages: (path: string) => invoke<PageInfo[]>("comic_pages", { path }),
  comicPageNames: (path: string) => invoke<string[]>("comic_page_names", { path }),
  comicPage: (path: string, entry: string) => invoke<string>("comic_page", { path, entry }),
  playerOpen: (category: string, categoryPath: string, title: string) =>
    invoke<{ src: string; duration: number; subtitle: string | null; transcoding: boolean; transcoded: number }>(
      "player_open", { category, categoryPath, title }),
  playerStop: () => invoke<void>("player_stop"),
  cacheInfo: () => invoke<{ path: string; used_bytes: number; limit_bytes: number }>("cache_info"),
  cacheClear: () => invoke<number>("cache_clear"),
  launchGame: (categoryPath: string, title: string) =>
    invoke<void>("launch_game", { categoryPath, title }),
  normalizeSubtitles: (inDir: string) =>
    invoke<SubReport[]>("normalize_subtitles", { inDir }),
  fillSubtitles: (inDir: string) => invoke<FillReport>("fill_subtitles", { inDir }),
  readSubtitleContext: (inDir: string, file: string, centerLines: number[], radius: number) =>
    invoke<ContextLine[]>("read_subtitle_context", { inDir, file, centerLines, radius }),
  saveSubtitleEdits: (inDir: string, file: string, edits: LineEdit[]) =>
    invoke<SubIssue[]>("save_subtitle_edits", { inDir, file, edits }),
  tagSubtitleForeign: (inDir: string, file: string, srcLines: number[]) =>
    invoke<SubIssue[]>("tag_subtitle_foreign", { inDir, file, srcLines }),
  readSubtitleDialogues: (inDir: string, file: string) =>
    invoke<ContextLine[]>("read_subtitle_dialogues", { inDir, file }),
  shiftSubtitleTimeline: (inDir: string, file: string, fromLine: number, deltaCs: number) =>
    invoke<ShiftReport>("shift_subtitle_timeline", { inDir, file, fromLine, deltaCs }),
  getSubtitleInputDir: () => invoke<string | null>("get_subtitle_input_dir"),
  setSubtitleInputDir: (path: string) => invoke<void>("set_subtitle_input_dir", { path }),
  subtitleOutputDir: () => invoke<string>("subtitle_output_dir"),
  openSubtitleOutputDir: () => invoke<void>("open_subtitle_output_dir"),
  archiveComics: () => invoke<ArchiveReport[]>("archive_comics"),
  mediaUpdate: (id: number, category: string, categoryPath: string, title: string,
    coverPath: string | null, description: string | null) =>
    invoke<void>("media_update", { id, category, categoryPath, title, coverPath, description }),
  renameFolder: (kind: string, category: string, oldPath: string, newName: string) =>
    invoke<void>("rename_folder", { kind, category, oldPath, newName }),
  moveFolder: (kind: string, category: string, oldPath: string, targetCategory: string, targetParent: string) =>
    invoke<void>("move_folder", { kind, category, oldPath, targetCategory, targetParent }),
  mediaCreate: (kind: string, category: string, categoryPath: string, title: string,
    coverPath: string | null, description: string | null) =>
    invoke<number>("media_create", { kind, category, categoryPath, title, coverPath, description }),
  mediaDelete: (id: number) => invoke<void>("media_delete", { id }),
  comicUpdate: (id: number, categoryPath: string, title: string,
    coverPath: string | null, description: string | null) =>
    invoke<void>("comic_update", { id, categoryPath, title, coverPath, description }),
  comicDelete: (id: number) => invoke<void>("comic_delete", { id }),
  gameUpdate: (id: number, categoryPath: string, title: string,
    coverPath: string | null, description: string | null) =>
    invoke<void>("game_update", { id, categoryPath, title, coverPath, description }),
  gameDelete: (id: number) => invoke<void>("game_delete", { id }),
  importCoverCropped: (srcImage: string, x: number, y: number, w: number, h: number, kind: string) =>
    invoke<string>("import_cover_cropped", { srcImage, x, y, w, h, kind }),
  deleteCoverFile: (path: string) => invoke<void>("delete_cover_file", { path }),
  setServiceKey: (service: Service, key: string) => invoke<void>("set_service_key", { service, key }),
  getServiceKey: (service: Service) => invoke<string | null>("get_service_key", { service }),
  openServiceSignup: (service: Service) => invoke<void>("open_service_signup", { service }),
  fetchPosterFor: (category: string, categoryPath: string, title: string) =>
    invoke<string>("fetch_poster_for", { category, categoryPath, title }),
  dbReset: () => invoke<DbResetResult>("db_reset"),
  cleanCovers: () => invoke<CleanCoversResult>("clean_covers"),
  categoryExport: (key: TransferKey, dest: string) => invoke<ExportReport>("category_export", { key, dest }),
  categoryImport: (key: TransferKey, src: string) => invoke<ImportReport>("category_import", { key, src }),
};
