//! aibox-core — AiBOX 稳定原语层。
//!
//! 本 crate **必须可脱离 Tauri 独立编译与单测**（Linux 本机 `cargo test -p aibox-core`）。
//! 业务编排在 TS 侧；这里只提供可复用、可离线单测的原语：
//!
//! | 模块 | 内容 |
//! |---|---|
//! | [`paths`] | `~/` / `%LOCALAPPDATA%` 路径展开、`~/.aibox/` 数据根 |
//! | [`redact`] | key 脱敏 `sk-****1234` + 诊断导出正则扫描 |
//! | [`download`] | 包装 aibox-net `download_fallback`（内容寻址 dest 落 cache/downloads，进度闭包上抛） |
//! | [`prefetch`] | 后台预下载：选主安装包 + settings 开关 + 缓存命中秒过（空闲资源榨干） |
//! | [`verify`] | SHA-256 校验（复用 net 的 `sha256_file`，S1 零豁免） |
//! | [`exec`] | 静默安装执行（nsis-silent / npm-prefix / script，零提权，超时+4KB 截断） |
//! | [`probe`] | 运行探测命令 + regex expect → 真实版本字符串（V2 不变量） |
//! | [`fsops`] | 备份 `.bak.<ts>`、JSON/JSON5 合并保键、原子写+回读校验 |
//! | [`manage`] | MANAGE 维护模式：dataPaths 备份（路径树 + 还原清单）/ 白名单卸载（越界拒绝、零提权） |
//! | [`restore`] | 安全自动还原：manifest 驱动（**白名单来自调用方给的 dataPaths**；越界/软链/校验不符跳过；覆盖前先保全旧数据） |
//! | [`config`] | CONFIG C5：`config_write` 全流程（备份→合并→回读→脱敏返回） |
//! | [`scan`] | `scan_system`：OS/磁盘/内存/Node/Git/WSL/已装应用/端口 18789（cfg 双实现） |
//! | [`diagzip`] | 诊断打包（日志+ScanReport+计划+版本+系统信息）+ 强制脱敏扫描 |
//! | [`registry`] | registry 多源交叉（jsdelivr/raw/GitHub API/aibox.im 任二一致，S2）+ API 单源 blob 校验兜底 + 12h 缓存 + locales |
//! | [`region`] | 区域判定（初值信号 + github 实测覆盖） |
//! | [`matrix`] | 资源-通道矩阵展开（registry 数据优先，内置 v1.1 基线兜底） |
//! | [`verify_send`] | VERIFY：经 provider 发真实 "Say OK"（max_tokens=8） |
//! | [`update`] | update_check：GitHub releases/latest（调用方做 5min 缓存） |
//! | [`selfupdate`] | 本体自动更新阶段 1：releases 选包 → 下载 → **size+sha256 校验** → `~/.aibox/updates/` 暂存（不自我替换） |
//! | [`applyupdate`] | 本体自动更新阶段 2：帮助进程替换自身 + 启动校验（boot-ok）+ 自动回滚 + 失败版本封禁 |
//! | [`stats`] | 旧版统计 IPC 兼容（无 I/O） |
//! | [`telemetry`] | 匿名使用遥测：设备画像（只读）+ 事件上报（5s 超时/节流/后台线程，默认开可关） |
//! | [`uiprefs`] | UI 偏好（`settings.json` → `ui.lang`；13 语种 id 校验 + 归一化） |
//! | [`board`] | 公告 / 广告的本地缓存（`~/.aibox/board.json`，64 KiB 上限 + 形状校验） |
//! | [`appsig`] | macOS 应用签名 / 公证状态（未签名应用的「第一次怎么打开」提示） |
//! | [`license`] | 邀请码 / 激活码：设备指纹（只上行 SHA-256）、本地状态、激活/恢复/7 天静默校验、命令层闸门 |

pub mod appsig;
pub mod applyupdate;
pub mod board;
pub mod config;
pub mod config_tpl;
pub mod content_digest;
pub mod datapaths;
pub mod diagzip;
pub mod download;
pub mod exec;
pub mod fsops;
pub mod license;
pub mod manage;
mod manage_paths;
pub mod manage_policy;
pub mod matrix;
pub mod paths;
pub mod prefetch;
pub mod preserved;
pub mod proxy_sys;
pub mod probe;
pub mod redact;
pub mod region;
pub mod registry;
pub mod restore;
pub mod restore_diagnostics;
pub mod scan;
pub mod selfupdate;
pub mod stats;
pub mod tasklog;
pub mod telemetry;
pub mod uiprefs;
pub mod update;
pub mod verify;
pub mod verify_send;

mod err;

pub use err::{CoreError, CoreResult};

/// aibox 数据根：`~/.aibox/`（隔离原则：aibox 管的一切都在此前缀内）。
pub const AIBOX_DIR: &str = ".aibox";
