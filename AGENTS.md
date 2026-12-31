# ZhenxinHex 代理开发规范

本文件面向参与 ZhenxinHex 开发的编码代理。当前仓库版本为 **v0.7.1**，采用 Rust edition 2021 的 4-crate Workspace，业务接口统一为 `/api/v2`，健康检查为 `/api/health`，最低兼容客户端版本为 `0.3.0`。旧版业务路由返回 `426 CLIENT_UPGRADE_REQUIRED`。

[评分 V3（第五版）](docs/RATING_V3.md) 是可选的服务端规则，契约扩展见 `crates/zhenxin-core/src/v3.rs`。缺少算法标记的旧规则仍按 V2；新库及升级均不得自动启用 V3。涉及 V3 的试算、发布和回退要求管理端声明 `ratingProtocol: 3`。

## 目录与模块索引

| 路径 | 职责与入口 |
| --- | --- |
| `crates/zhenxin-core/src/` | 共享 JSON 契约（`model.rs`、`v2.rs`、`capture.rs`）、共享房间协议（`rooms.rs`）和七项对局荣誉计算（`honors.rs`） |
| `crates/zhenxin-lcu/src/` | 本机 LCU 凭据与 HTTP 封装（`token.rs`、`http.rs`）、混合资源目录与图标缓存（`assets.rs`）及接口封装（`api/`，含 `api/lobby/room.rs`） |
| `crates/zhenxin-server/src/` | 启动与配置（`main.rs`、`config.rs`）、鉴权（`auth.rs`）、路由（`routes.rs`）、SQLite WAL 与业务（`db.rs`、`service.rs`、`stats.rs`、`capture.rs`）、客户端自报与战绩查询（`insights.rs`）、评分与分组（`scoring/`、`lobby.rs`）、候选发布（`publication.rs`、`rating_jobs.rs`）、内存共享房间（`rooms/`）和离线审计（`diagnostics.rs`、`bin/rating-audit.rs`） |
| `crates/zhenxin-app/src/` | GPUI 主入口与单实例引导（`main.rs`、`welcome.rs`、`single_instance.rs`）、后台运行时与协作（`runtime.rs`、`community.rs`、`room_session/`）、敌友胜率和总战绩的请求状态与界面（`insights.rs`、`views/insights.rs`）、浮窗与赛后战报（`overlay/`、`postgame.rs`）、更新器（`updater.rs`、`updater/manifest.rs`）、配置与接口（`config.rs`、`api.rs`、`admin_v2.rs`、`theme.rs`、`tray.rs`、`state.rs`）以及界面（`ui/`、`views/`） |
| `docker-compose.yml`、`.env.example` | 服务端容器编排和环境变量模板 |
| `packaging/windows/ZhenxinHex.iss` | Windows Inno Setup 安装包脚本（默认版本号 `MyAppVersion`） |
| `.github/workflows/ci.yml` | `push` / `pull_request` 到 `main`、`master` 时执行的 CI 检查与 Docker 冒烟测试 |
| `.github/workflows/release.yml` | `v*` 标签或手动触发的 Release 构建流程 |
| `.github/scripts/sign-update.mjs`、`.github/update-public-key.txt` | 稳定版更新清单签名脚本与内置 Ed25519 公钥 |

核心文档：[README.md](./README.md) 介绍功能与快速开始；[docs/ARCHITECTURE.md](./docs/ARCHITECTURE.md) 说明架构、表结构、接口与壳层尺寸；[docs/DEPLOYMENT.md](./docs/DEPLOYMENT.md) 说明部署、备份、迁移和更新签名；[docs/RATING_V2.md](./docs/RATING_V2.md) 定义 V2 评分公式与回归用例；[docs/RATING_AUDIT.md](./docs/RATING_AUDIT.md) 说明离线审计命令；[CLAUDE.md](./CLAUDE.md) 提供模块速查。

## 硬性架构与安全约束

- **契约联动**：修改 REST DTO、枚举或路由时，同步核对 `crates/zhenxin-core/src/{model,v2,rooms}.rs`、`crates/zhenxin-server/src/routes.rs`、`crates/zhenxin-server/src/rooms/mod.rs` 和 `crates/zhenxin-app/src/api.rs`。
- **端侧边界**：`zhenxin-app` 只采集、上传、展示和缓存数据。不要在客户端本地计算贡献分、奖章、能力值、排名、胜率或分组。连接客户端、切号和登记房间均不自动入册。
- **评分与发布**：评分函数保持纯函数，不读系统时间、数据库或网络。[自动重算](docs/ARCHITECTURE.md#自动重算与单局判定)只消费限定变更，不得纳入手工草案。争议保留原报。单局身份纠正、规则和其他待审变更走管理员试算、核对差异再发布。新版单局判定须用管理员详情版本显式申请自动重算，旧端继续 stage。有积压时阻止手工历史试算、发布和手动赛季操作，不阻断定时换季。
- **赛季**：仅已发布的 V3 可启用，管理写入另需 `seasonProtocol: 1`。服务端 `seasons.rs` 管理日程，`scoring/seasons.rs` 按推算结束时间归季，`publication/season_storage.rs` 校验继承与事件链。已发生的边界不可修改，历史视图不得替换当前分队数据。
- **共享房间边界**：房间目录、方案、队列和会话只保存在服务端单进程内存中，不写入 SQLite。除签发会话接口外，房间请求除 Bearer Token 外还须携带 `X-Room-Session`。
- **隐私与密钥红线**：禁止提交 `.env`、`data/`、`target/`、`*.sqlite3*`、图标缓存、真实玩家标识、生产快照或口令。`UPDATE_SIGNING_KEY` 只存 GitHub Actions Secret，不得写入仓库、命令行参数或日志。
- **保护未暂存改动**：操作 Git 前先跑 `git status` 和 `git diff`，只暂存与本次任务相关的文件，不要还原或误提交用户尚未确认的修改。

## 常用构建与验证命令

```bash
# 格式与静态检查
cargo fmt --all -- --check
cargo clippy --locked -p zhenxin-core -p zhenxin-lcu -p zhenxin-server --all-targets -- -D warnings
cargo clippy --locked --workspace --all-targets -- -D warnings

# 全量测试
cargo test --locked --workspace

# 离线审计合成夹具测试
cargo test --locked --offline -p zhenxin-server --test rating_audit

# 更新清单签名与 Rust 验签互操作测试（需本机 Node.js 22）
cargo test --locked -p zhenxin-app node_sign_update_interoperates_with_rust_verifier -- --nocapture

# 构建产物
cargo build --locked --release -p zhenxin-app --bin ZhenxinHex
docker build -f crates/zhenxin-server/Dockerfile -t zhenxinhex-server:local .
```

Windows PowerShell 5.1 不支持 `&&` 与 `||`，串联命令请用 `;` 并检查 `$LASTEXITCODE`。

## 代码、文档与发布约定

- **代码格式**：遵循 `rustfmt.toml`（edition `2021`、`max_width = 100`、4 空格缩进、Unix LF）。`crates/zhenxin-app` 无 `lib.rs` 且 CI 启用 `-D warnings`，未使用的预留代码需清理或加 `#[allow(dead_code)]`。
- **中文与排版**：界面文案、注释与文档默认用简体中文；代码标识符、配置键名、命令与路径保持原样。中文与英文、数字之间加半角空格，数字与英文单位之间加半角空格，使用全角标点和双引号 `“ ”`，避免直角引号与长句。
- **数据库迁移**：表结构变动以新增版本迁移实现，保留旧输入与评分快照，并覆盖迁移失败回滚、重复重放、过期批次拒发和恢复演练。
- **版本同步**：升级版本号时，同步更新 `Cargo.toml`、`Cargo.lock`、`packaging/windows/ZhenxinHex.iss`、`README.md`、`docs/ARCHITECTURE.md`、`docs/DEPLOYMENT.md`、`CLAUDE.md` 和 `AGENTS.md`，必要时更新 `docs/RATING_V2.md` 与 `docs/RATING_AUDIT.md` 的适用版本说明。
- **发布限制**：未经用户明确要求，不要创建或推送 Git 标签，也不要手动触发 `.github/workflows/release.yml`。
