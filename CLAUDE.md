# ZhenxinHex 开发约定

## 项目概述

ZhenxinHex 是一个纯 Rust 编写的英雄联盟自定义内战战绩跟踪、OpenSkill 评分与均衡分组项目，基于 `wnzzer/rank-analysis`（MIT）精简重构。已彻底移除原 Tauri、WebView2、Vue 3 与 Node.js 依赖。

## Workspace 结构

```text
Cargo.toml                  # 4-crate Workspace（edition 2021，v0.1.0）
crates/zhenxin-core/        # 共享 DTO、有效内战判定、OpenSkill 评分与均衡分组算法
crates/zhenxin-lcu/         # 无 Tauri/WS 的本地 LCU HTTP 客户端与混合图标缓存
crates/zhenxin-server/      # Axum 0.8 + SQLite WAL 同步服务端与 Dockerfile
crates/zhenxin-app/         # GPUI（gpui-kit 1.1.0）Windows 桌面客户端与系统托盘
```

## 前后端协作分工

- **后端范围**：`crates/zhenxin-core`、`crates/zhenxin-lcu`、`crates/zhenxin-server`、`docker-compose.yml`、`.env.example`。
- **前端与工程范围**：`crates/zhenxin-app`（UI 壳层、视图、主题、托盘、图标资源）、`.github/workflows/*`、项目文档与清理。
- **契约一致性**：任何 REST DTO、枚举或路由改动都必须同时核对 `crates/zhenxin-core/src/model.rs`、`crates/zhenxin-server/src/routes.rs` 与 `crates/zhenxin-app/src/api.rs`。

## 核心模块速查

- **`zhenxin-core/src/`**：
  - `model.rs`：前后端共享 JSON 契约（`serde(rename_all = "camelCase")`）。
  - `eligibility.rs`：自定义对局判定与队伍完整性校验。
  - `rating.rs`：OpenSkill（Plackett-Luce）全量重放、胜率预测与表现微调。
  - `balance.rs`：2–10 偶数玩家枚举分队与锁边/同队/拆开约束求解。
- **`zhenxin-lcu/src/`**：
  - `token.rs`：Windows 读取 `LeagueClientUx.exe` 命令行/lockfile 凭据（非 Windows 提供 stub）。
  - `assets.rs`：LCU 优先 + Data Dragon 兜底 + 磁盘缓存 PNG 图标管理器。
  - `api/{summoner,phase,lobby,match_history,game_detail}.rs`：纯 HTTP LCU 接口封装。
- **`zhenxin-server/src/`**：
  - `main.rs`：读取环境变量与加载 `Config::from_env()`。
  - `config.rs`：校验 `MEMBER_TOKEN` / `ADMIN_TOKEN`、`DATABASE_PATH` 与 `BIND_ADDR` 格式。
  - `auth.rs`：基于 `subtle::ConstantTimeEq` 的双 Token Bearer 鉴权中间件。
  - `db.rs`：SQLite WAL 事务封装与 `recompute_all()` 全量重算。
  - `service.rs`：业务处理与 `RecordQuery` 分页统计。
- **`zhenxin-app/src/`**：
  - `main.rs`：GPUI 根视图壳层、窗口/托盘事件泵与交互动作调度。
  - `runtime.rs`：独立 OS 线程 Tokio 运行时，5 秒轮询 LCU 与异步调用服务端 API。
  - `config.rs` / `api.rs` / `theme.rs` / `tray.rs` / `state.rs`。
  - `ui/{titlebar,sidebar,statusbar}.rs`：38px 标题栏、68px 侧栏、28px 底部状态栏。
  - `views/{record,match_detail,roster,room,settings}.rs`：各主视图与详情面板。

## 常用开发命令

```bash
cargo fmt --all -- --check
cargo clippy -p zhenxin-core -p zhenxin-lcu -p zhenxin-server --all-targets -- -D warnings
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo build --release -p zhenxin-app --bin ZhenxinHex
docker build -f crates/zhenxin-server/Dockerfile -t zhenxinhex-server:local .
```

## 代码与质量约定

- 代码格式遵循根目录 `rustfmt.toml`（edition `2021`, `max_width = 100`, 4 空格缩进，Unix LF）。
- `crates/zhenxin-app` 为纯二进制 crate（无 `lib.rs`），`ci.yml` 启用了 `-D warnings`，未接入 UI 的预留字段/方法需清理或显式标注 `#[allow(dead_code)]`。
- 界面文案、错误提示、文档与注释默认使用简体中文；代码标识符、配置键名、命令行命令与文件路径保持原样。
- LCU 相关能力与 Windows 系统托盘需在 Windows 实机或 `windows-latest` CI 验证。
- 涉及数据库变更时保持 `migrations/001_init.sql` 与 `db.rs` 事务一致；避免跳过 `recompute_all()` 导致评分与统计快照漂移。
- 提交前请勿将 `.env`、本地 `data/`、`/target`、本地 `*.sqlite3*` 或图标缓存纳入 Git 暂存区。
