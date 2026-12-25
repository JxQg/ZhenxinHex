# ZhenxinHex 开发约定

## 项目概述

ZhenxinHex 是一套面向熟人开黑与社区内战的纯 Rust 英雄联盟自定义对局战绩跟踪、OpenSkill 评分与均衡分组项目。

## Workspace 结构

```text
Cargo.toml                  # 4-crate Workspace（edition 2021，v0.2.0）
crates/zhenxin-core/        # 共享 DTO、有效内战判定、OpenSkill 评分与均衡分组算法
crates/zhenxin-lcu/         # 本地 LCU HTTP 客户端、好友列表与混合图标缓存
crates/zhenxin-server/      # Axum 0.8 + SQLite WAL 同步服务端与 Dockerfile
crates/zhenxin-app/         # GPUI（gpui-kit 1.1.0）Windows 桌面客户端与系统托盘
```

## 前后端协作分工

- **后端范围**：`crates/zhenxin-core`、`crates/zhenxin-lcu`、`crates/zhenxin-server`、`docker-compose.yml`、`.env.example`。
- **前端与工程范围**：`crates/zhenxin-app`（UI 壳层、视图、主题、托盘、图标资源）、`.github/workflows/*`、项目文档。
- **契约一致性**：任何 REST DTO、枚举或路由改动都必须同时核对 `crates/zhenxin-core/src/model.rs`、`crates/zhenxin-server/src/routes.rs` 与 `crates/zhenxin-app/src/api.rs`。

## 核心模块速查

- **`zhenxin-core/src/`**：
  - `model.rs`：前后端共享 JSON 契约（`serde(rename_all = "camelCase")`，含向后兼容的 `IngestParticipant.augments`）。
  - `eligibility.rs`：自定义对局判定与队伍完整性校验。
  - `rating.rs`：OpenSkill（Plackett-Luce）全量重放、胜率预测、表现微调、`MIN_RANKED_GAMES = 10` 定级门槛及单局表现分与 MVP/SVP 判定（`score_match_participants`）。
  - `balance.rs`：2–10 偶数玩家枚举分队与锁边/同队/拆开约束求解。
- **`zhenxin-lcu/src/`**：
  - `token.rs`：Windows 读取 `LeagueClientUx.exe` 命令行/lockfile 凭据（非 Windows 提供 stub）。
  - `assets.rs`：LCU 本地优先 + Data Dragon `zh_CN` / Community Dragon `zh_cn` 兜底的 `GameAssetCatalog` 映射与 PNG 图标（英雄/装备/技能/海克斯）缓存管理器。
  - `api/{summoner,friends,phase,lobby,match_history,game_detail}.rs`：纯 HTTP LCU 接口封装（含 Riot ID 控制字符清洗、`alias/lookup` 查询及 `playerAugment1..6` 解析）。
- **`zhenxin-server/src/`**：
  - `main.rs`：读取环境变量与加载 `Config::from_env()`。
  - `config.rs`：校验 `MEMBER_TOKEN` / `ADMIN_TOKEN`、`DATABASE_PATH` 与 `BIND_ADDR` 格式。
  - `auth.rs`：基于 `subtle::ConstantTimeEq` 的双 Token Bearer 鉴权中间件。
  - `db.rs`：SQLite WAL 事务封装与 `recompute_all()` 全量重算。
  - `service.rs`：业务处理与 `RecordQuery` 分页统计。
- **`zhenxin-app/src/`**：
  - `main.rs`：GPUI 根视图壳层、窗口/托盘事件泵与交互动作调度。
  - `runtime.rs`：独立 OS 线程 Tokio 运行时，5 秒轮询 LCU、拉取好友列表、自动加入名单与异步调用服务端 API。
  - `config.rs` / `api.rs` / `theme.rs` / `tray.rs`（含 Windows `SW_HIDE` / `SW_SHOW` 隐藏到托盘并移除任务栏图标）/ `state.rs`。
  - `ui/{titlebar,sidebar,dock,statusbar}.rs`：44px 融合标题导航栏（左侧栏折叠开关左置、仅离线时显示「离线快照」徽章）、可拖拽调宽/可折叠左侧花名册速切栏（本机账号置顶分割）、可拖拽调宽/可折叠右侧多态联动抽屉（房间 / 好友）、26px 底部状态栏。
  - `views/{record,match_detail,roster,room,admin,settings}.rs`：各主视图与嵌入战绩页主舞台的宽屏详尽对局详情组件（`admin.rs` 仅在管理员服务器密钥校验通过后显示）。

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
