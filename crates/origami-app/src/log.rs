//! 日志：内存记录（供日志面板显示）+ 按天滚动落盘（契约 02 §6 / 03 §2.6）。
//!
//! - 日志文件：应用配置目录 `logs/YYYY-MM-DD.log`，UTF-8 一行一条，
//!   格式 `[HH:MM:SS.mmm][级别][文件名] 消息`；面板显示时时间截为 `[HH:MM]`；
//! - 按天滚动：启动时创建 `logs/` 并清理 7 天前的日志文件；
//! - 写盘失败不阻断：程序照常运行，面板只提示一条 warning，之后不再重复报错；
//! - 面板“清空”只清空内存记录，不删除日志文件（文件只追加）。

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::time::{Duration, SystemTime};

use chrono::Local;
use origami_core::types::{LogLevel, LogRecord};

/// 面板保留的最大条数，避免长时间运行内存无限增长（超出后丢弃最早的）。
const MAX_PANEL_ENTRIES: usize = 2000;
/// 日志文件保留天数（02 §6）。
const KEEP_DAYS: u64 = 7;

/// 应用日志：内存面板记录 + 文件追加写入。
pub struct Logger {
    entries: Vec<LogRecord>,
    logs_dir: Option<PathBuf>,
    /// 当前 SVG 文件名（日志的 `[文件名]` 字段，无文件上下文用 `-`）。
    current_file: String,
    /// 写盘失败只提示一次（02 §6）。
    write_failed: bool,
}

impl Logger {
    /// 初始化：准备应用配置目录下的 `logs/`，清理 7 天前的日志文件。
    pub fn new() -> Self {
        let logs_dir = config_dir().map(|d| d.join("logs"));
        if let Some(dir) = &logs_dir {
            let _ = fs::create_dir_all(dir);
            cleanup_old_logs(dir);
        }
        Self {
            entries: Vec::new(),
            logs_dir,
            current_file: "-".to_owned(),
            write_failed: false,
        }
    }

    /// 日志文件所在目录（`None` 表示解析不到应用配置目录）。
    pub fn logs_dir(&self) -> Option<&std::path::Path> {
        self.logs_dir.as_deref()
    }

    /// 面板显示用：只读访问内存日志记录。
    pub fn entries(&self) -> &[LogRecord] {
        &self.entries
    }

    /// 设置当前 SVG 文件名（后续日志的 `[文件名]` 字段）。
    pub fn set_current_file(&mut self, name: &str) {
        self.current_file = if name.is_empty() {
            "-".to_owned()
        } else {
            name.to_owned()
        };
    }

    pub fn info(&mut self, message: impl Into<String>) {
        self.push(LogLevel::Info, message.into());
    }

    pub fn warn(&mut self, message: impl Into<String>) {
        self.push(LogLevel::Warning, message.into());
    }

    pub fn error(&mut self, message: impl Into<String>) {
        self.push(LogLevel::Error, message.into());
    }

    fn push(&mut self, level: LogLevel, message: String) {
        let record = LogRecord {
            time: Local::now().format("%H:%M:%S%.3f").to_string(),
            level,
            file: self.current_file.clone(),
            message,
        };
        self.write_line(&record);
        self.entries.push(record);
        if self.entries.len() > MAX_PANEL_ENTRIES {
            let overflow = self.entries.len() - MAX_PANEL_ENTRIES;
            self.entries.drain(0..overflow);
        }
    }

    /// 追加写入当日日志文件；失败时只在面板提示一次 warning，不阻断程序。
    fn write_line(&mut self, record: &LogRecord) {
        if self.write_failed {
            return;
        }
        let Some(dir) = self.logs_dir.clone() else {
            self.report_write_failure("无法确定应用配置目录");
            return;
        };
        let line = format!(
            "[{}][{}][{}] {}\n",
            record.time,
            record.level.as_str(),
            record.file,
            record.message
        );
        let date = Local::now().format("%Y-%m-%d").to_string();
        let result = (|| -> std::io::Result<()> {
            fs::create_dir_all(&dir)?;
            let mut file = OpenOptions::new()
                .create(true)
                .append(true)
                .open(dir.join(format!("{date}.log")))?;
            file.write_all(line.as_bytes())
        })();
        if let Err(e) = result {
            self.report_write_failure(&e.to_string());
        }
    }

    fn report_write_failure(&mut self, reason: &str) {
        self.write_failed = true;
        self.entries.push(LogRecord {
            time: Local::now().format("%H:%M:%S%.3f").to_string(),
            level: LogLevel::Warning,
            file: self.current_file.clone(),
            message: format!("日志文件写入失败（后续不再提示）: {reason}"),
        });
    }
}

impl Default for Logger {
    fn default() -> Self {
        Self::new()
    }
}

/// 应用配置目录（02 §8.3，`layout.json` 与 `logs/` 的父目录）。
pub(crate) fn config_dir() -> Option<PathBuf> {
    let env = |key: &str| std::env::var_os(key).map(PathBuf::from);
    if cfg!(target_os = "windows") {
        env("APPDATA").map(|d| d.join("origami"))
    } else if cfg!(target_os = "macos") {
        env("HOME").map(|d| d.join("Library/Application Support/origami"))
    } else {
        env("XDG_CONFIG_HOME")
            .or_else(|| env("HOME").map(|d| d.join(".config")))
            .map(|d| d.join("origami"))
    }
}

/// 清理超过保留天数的日志文件（按修改时间判断，启动时执行一次）。
fn cleanup_old_logs(dir: &std::path::Path) {
    let Ok(read_dir) = fs::read_dir(dir) else {
        return;
    };
    let max_age = Duration::from_secs(KEEP_DAYS * 24 * 60 * 60);
    let now = SystemTime::now();
    for entry in read_dir.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("log") {
            continue;
        }
        let old = entry
            .metadata()
            .ok()
            .and_then(|m| m.modified().ok())
            .and_then(|t| now.duration_since(t).ok())
            .map(|age| age > max_age)
            .unwrap_or(false);
        if old {
            let _ = fs::remove_file(path);
        }
    }
}
