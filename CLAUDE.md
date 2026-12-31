# ZhenxinHex 开发约定

ZhenxinHex 是一套面向熟人开黑与社区内战的纯 Rust 英雄联盟自定义对局工具，负责战绩跟踪、服务端统一评分和均衡分组。跨代理通用的仓库约束、发布规范与完整索引见 [AGENTS.md](./AGENTS.md)。

## Workspace 结构

```text
Cargo.toml                  # 4-crate Workspace（edition 2021，v0.7.1）
crates/zhenxin-core/        # 共享 DTO、房间协议、七项荣誉与账号格式校验
crates/zhenxin-lcu/         # 本地 LCU HTTP 客户端、好友列表、房间采集与混合图标缓存
crates/zhenxin-server/      # Axum 0.8 + SQLite WAL 同步服务端、内存共享房间与 Dockerfile
crates/zhenxin-app/         # GPUI（gpui-kit 1.1.0）Windows 桌面客户端、浮窗、更新器与托盘
```

## 前后端协作分工

- **后端范围**：`crates/zhenxin-core`、`crates/zhenxin-lcu`、`crates/zhenxin-server`、`docker-compose.yml`、`.env.example`。
- **前端与工程范围**：`crates/zhenxin-app`（UI 壳层、视图、主题、托盘、浮窗、更新器和图标资源）、`packaging/windows/*`、`.github/*` 与项目文档。
- **契约一致性**：改动任何 REST DTO、枚举或路由时，同时核对 `crates/zhenxin-core/src/model.rs`、`crates/zhenxin-core/src/rooms.rs`、`crates/zhenxin-core/src/v2.rs`、`crates/zhenxin-server/src/routes.rs`、`crates/zhenxin-server/src/rooms/mod.rs` 和 `crates/zhenxin-app/src/api.rs`。

## 核心模块速查

- **`zhenxin-core/src/`**：
  - `model.rs`、`v2.rs`、`v3.rs`、`capture.rs`：前后端共享 JSON 契约（`serde(rename_all = "camelCase")`，含时间线、采集证据与可选的第五版明细）。
  - `rooms.rs`：共享房间、分队方案、候补队列和会话协议类型。
  - `honors.rs`：完整 5v5 的七项全场荣誉计算（经济、补刀、击杀、助攻、承伤、控制时长与总治疗）。
- **`zhenxin-lcu/src/`**：
  - `token.rs`、`http.rs`：Windows 读取 `LeagueClientUx.exe` 命令行与 lockfile 凭据（非 Windows 提供 stub）以及 HTTP 封装。
  - `assets.rs`：LCU 本地优先，缺失时回退 Data Dragon `zh_CN` 与 Community Dragon `zh_cn`，管理 `GameAssetCatalog` 与 PNG 图标缓存。
  - `api/{summoner,friends,phase,lobby,match_history,game_detail}.rs` 与 `api/lobby/room.rs`：LCU 接口封装（含 Riot ID 控制字符清洗、`alias/lookup` 查询、实时房间席位解析和 `playerAugment1..6`）。
- **`zhenxin-server/src/`**：
  - `main.rs`、`config.rs`、`auth.rs`：读取环境变量，校验 `MEMBER_TOKEN`、`ADMIN_TOKEN`、`DATABASE_PATH` 与 `BIND_ADDR`，使用 `subtle::ConstantTimeEq` 校验双 Token Bearer 鉴权。
  - `db.rs`、`service.rs`、`stats.rs`、`capture.rs`：SQLite WAL 读写事务、已发布名单、战报补传与冲突处理、`RecordQuery` 分页统计。
  - `insights.rs`：客户端自报标识、正式批次敌友胜率与全服自定义战绩筛选。
  - `scoring/`、`lobby.rs`：资格、贡献、能力重放、分组与赛前登记。
  - `rooms/{mod,state}.rs`：纯内存单进程共享房间、分队方案、候补队列和 `X-Room-Session` 会话状态机（不写入 SQLite）。
  - `publication.rs`、`rating_jobs.rs`：冻结输入、试算、差异、发布和回退。
  - `seasons.rs`、`scoring/seasons.rs`、`publication/season_storage.rs`：[赛季日程、继承、归属和发布校验](docs/SEASONS.md)。共享契约在 `zhenxin-core/src/seasons.rs`，客户端在 `seasons.rs`、`admin_v2/seasons.rs` 及对应视图。
  - `diagnostics.rs`、`bin/rating-audit.rs`：[隔离副本离线审计](docs/RATING_AUDIT.md)。
- **`zhenxin-app/src/`**：
  - `main.rs`、`welcome.rs`、`single_instance.rs`：GPUI 根视图壳层、首次启动连接引导和单实例互斥。
  - `runtime.rs`、`runtime/collaboration.rs`：独立 OS 线程 Tokio 运行时，每 5 s 轮询 LCU、同步好友、响应录入和房间协作。
  - `insights.rs`、`views/insights.rs`：敌友胜率与总战绩的请求状态、发布版本核对、筛选和分页视图。
  - `community.rs`、`room_session/`、`overlay/`、`postgame.rs`：共享房间状态、换边留位与补位、跟随前台 LOL 窗口的独立浮窗、赛后十人战报。
  - `updater.rs`、`updater/manifest.rs`：直连优先与代理回退更新器，支持 `ZhenxinHex-update.json` Ed25519 验签。
  - `config.rs`、`api.rs`、`admin_v2.rs`、`theme.rs`、`tray.rs`、`state.rs`：配置与离线快照、HTTP 封装、管理接口、深浅外观与 6 组强调色和双密度、Windows 系统托盘（`SW_HIDE` / `SW_SHOW`）。
  - `ui/{titlebar,sidebar,dock,statusbar}.rs`：顶栏（舒适 `48 px` / 紧凑 `42 px`，含左侧栏开关、更新入口、右侧抽屉开关与外观切换）、左侧花名册栏（默认 `236 px`，范围 `188 px～360 px`，含搜索框与本机账号置顶）、右侧联动抽屉（默认 `268 px`，范围 `220 px～480 px`，含“房间”和“好友”）、底栏（舒适 `30 px` / 紧凑 `26 px`）。
  - `views/{record,match_detail,roster,room,admin,settings,honors}.rs`：各主视图、嵌入战绩页的对局详情和七项荣誉组件（`admin.rs` 仅在管理员密钥校验通过后显示）。

## 评分与协作实现约定

- [V3 第五版](docs/RATING_V3.md) 在服务端按算法版本分派。升级不改变正式榜；V3 需管理员显式试算、核对与发布。事件、奖章和独立连胜奖励不参与能力调幅。

- [评分规则与合成用例](docs/RATING_V2.md)是算法验收基准，[架构说明](docs/ARCHITECTURE.md)描述接口边界。业务统一使用 `/api/v2`，仅健康检查保留 `/api/health`。旧业务请求返回 `426`，不做客户端降级算分。
- 桌面端只负责采集、上传、交互与缓存。不要在客户端本地生成贡献、奖章、能力、排行、胜率或分组。登录、切号和登记不自动入册；断网只看快照和选人。异步响应须核对房间、请求与批次。
- 服务端先校验自定义海克斯 5v5 和实际身份，再判定社区归属。访客跨局计分但不公开排名。按时间重放，先冻结再同步更新十人。名单满 10 场按未取整 `μ` 降序，同值并列。分组和结算共享预测，不因使用软件改变权重。
- 评分函数不读系统时间、数据库或网络。确定性输入包含赛季计划、规则、身份、战报修订和历史状态。符合条件的历史变更由后台合并重放，只消费自动任务中的变更。争议保留原报，身份纠正和规则变更仍走手工试算与发布。
- [自动重算接口](docs/ARCHITECTURE.md#自动重算与单局判定)沿用 `/api/v2`。新版单局判定须带 `autoApply: true` 与管理员详情版本，旧端沿用 stage。队列有积压时阻止手工历史试算、发布和手动赛季操作，不阻断定时换季。客户端区分排队、待审与正式生效，使用 `runId` 和 `rosterRevision` 核对正式数据。
- 共享房间和候补队列仅存于服务端单进程内存，重启即清空，不持久化到 SQLite。除签发会话外，房间请求除 Bearer 外还须携带 `X-Room-Session`。
- 七项对局荣誉只比较完整 5v5 的十人数据，正值并列均可获得，不影响评分。
- 使用合成数据做回归。正式数据只允许在授权隔离副本中核对，且只输出匿名汇总。禁止把测试库当正式基线，禁止提交真实玩家标识、访问凭据、生产快照或更新签名私钥 `UPDATE_SIGNING_KEY`。
- 升级、签名密钥与恢复流程遵循[部署指南](docs/DEPLOYMENT.md)。

## 常用开发命令

```bash
cargo fmt --all -- --check
cargo clippy --locked -p zhenxin-core -p zhenxin-lcu -p zhenxin-server --all-targets -- -D warnings
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace
cargo build --locked --release -p zhenxin-app --bin ZhenxinHex
docker build -f crates/zhenxin-server/Dockerfile -t zhenxinhex-server:local .
```

## 代码与质量约定

- 代码格式遵循根目录 `rustfmt.toml`（edition `2021`、`max_width = 100`、4 空格缩进、Unix LF）。
- `crates/zhenxin-app` 为纯二进制 crate（无 `lib.rs`），`ci.yml` 启用了 `-D warnings`。未接入 UI 的预留字段或方法需清理，或显式标注 `#[allow(dead_code)]`。
- 界面文案、错误提示、文档与注释默认使用简体中文；代码标识符、配置键名、命令行命令与文件路径保持原样。
- LCU 相关能力与 Windows 系统托盘需在 Windows 实机或 `windows-latest` CI 验证。
- 数据库变化以新增版本迁移实现，保留旧输入与评分快照。覆盖迁移失败回滚、重复重放、过期批次拒发和恢复演练。
- 提交前确认未将 `.env`、本地 `data/`、`target/`、本地 `*.sqlite3*` 或图标缓存纳入 Git 暂存区。
