//! 应用数据管理：
//! - `migrate`：首启释放 seed、旧数据格式迁移；
//! - `maintenance`：设置页「系统数据整理」（数据库重置、无效封面清理）；
//! - `transfer`：设置页按分类导出 / 导入 zip 数据包。
pub mod maintenance;
pub mod migrate;
pub mod transfer;
