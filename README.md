# ZhenxinHex · 英雄联盟自定义对局评分与分组工具

ZhenxinHex 是一套面向熟人开黑 / 社区内战的**纯 Rust** 自定义对局记录、评分与均衡分组方案，包含：

- **桌面客户端（`zhenxin-app`）**：基于 **GPUI**（`gpui-kit 1.1.0`）原生渲染，彻底移除 WebView2 / Node.js / Vue 运行时，提供 38px 自定义无边框标题栏、68px 紧凑侧栏、28px 底部状态栏、深色哑光电竞 / 浅色双主题以及 Windows 系统托盘。
- **自建同步服务端（`zhenxin-server`）**：基于 **Axum 0.8 + SQLite WAL**，通过 Docker 部署，承担多人对局汇总、去重、名单管理、全量重算与双令牌鉴权。
- **共享核心库（`zhenxin-core`）**：统一定义 DTO 契约、有效内战筛选、OpenSkill（Plackett-Luce）评分引擎与带约束均衡分组求解器。
- **本地 LCU 适配器（`zhenxin-lcu`）**：仅负责读取 LOL 客户端凭据、召唤师信息、游戏阶段、自定义房间成员、对局记录与混合图标缓存（LCU 优先 + Riot Data Dragon 兜底）。

> 本项目基于开源项目 [wnzzer/rank-analysis](https://github.com/wnzzer/rank-analysis/tree/7e334bb610630c1714768bdeafe8e75843dbc236)（MIT 协议）精简重构而来，移除了原项目中的 AI 套壳、自动化 BP/Lua、OP.GG/Fandom、排位隐藏分、Supabase、Sentry 等冗余模块，聚焦自定义内战全链路。

## 核心功能

- **战绩查询与评分趋势**：展示玩家档案、OpenSkill 展示分与 `μ / σ`、置信度（暂定 / 定级中 / 已定级）、统计窗口切换（近 20 / 50 / 100 场 / 全部）、英雄筛选、分页对局列表与 10 人对局详情（含出装、召唤师技能图标、评分变动及管理员手工覆写）。
- **名单排行榜与多账号绑定**：支持一名玩家绑定主号与多个小号（按 `puuid` 归并共享同一评分）；管理员可通过 LCU `name#tag` 查找并录入新玩家、调整评分规则或触发全量历史重算。
- **自动增量同步与去重**：连接 LOL 客户端、切号以及对局结束时自动检查服务端已入库 ID，批量去重上传新对局；也支持一键同步全名单近期对局。
- **有效自定义对局判定**：默认命中名单内至少 **6** 名独立玩家（可配置 `1–10`）视为有效内战，自动排除训练/教学模式（`PRACTICE*` / `TUTORIAL*` / `queue_id == 3140`）、短局（默认 `< 300s`）、提前投降及队伍/胜负结构异常的对局；管理员支持单场强制计入/排除或恢复自动判定。
- **房间识别与均衡分组**：
  - **实时房间模式**：每 5 秒轮询 LCU 自定义房间，过滤机器人与观战位，未入名单者标为“新面孔”（默认基准分 `1500`，管理员可一键录入）。
  - **离线选人模式**：基于本地离线名单快照（`roster-cache.json`）勾选 2–10 名偶数玩家完成分组。
  - **约束与预测**：支持锁蓝 / 锁红、同队、拆开、临时加减分（`±25`），输出蓝红预测胜率条、多方案切换及一键复制到剪贴板。

## 快速开始

### 1. 启动自建服务端（Docker Compose）

```bash
cp .env.example .env
# 编辑 .env，填写彼此独立且不含空格的随机强密码：
# MEMBER_TOKEN=<成员只读与上传口令>
# ADMIN_TOKEN=<管理员读写口令>

mkdir -p ./data
# Linux 宿主机需为容器非 root 用户（UID 10001）授予写权限：
sudo chown -R 10001:10001 ./data

docker compose up -d
```

健康检查：

```bash
curl http://127.0.0.1:8787/api/health
```

镜像默认拉取 `ghcr.io/jxqg/zhenxinhex-server:latest`。更多反向代理、备份与故障排查见 [docs/DEPLOYMENT.md](./docs/DEPLOYMENT.md)。

> 仓库地址为 [JxQg/ZhenxinHex](https://github.com/JxQg/ZhenxinHex)，如需将本地 `origin` 切换为当前仓库地址可执行：
> ```bash
> git remote set-url origin https://github.com/JxQg/ZhenxinHex.git
> ```

### 2. 运行 Windows 桌面客户端

1. 前往仓库 GitHub Releases 下载 `ZhenxinHex-<version>-windows-x64.zip` 与对应 `.sha256` 校验文件。
2. 解压后直接运行 `ZhenxinHex.exe`（便携单文件，无需安装 WebView2 或额外运行时）。
3. 首次打开进入左侧 **设置** 页面，填写：
   - **服务端地址**：例如 `http://127.0.0.1:8787` 或你的 HTTPS 域名。
   - **访问令牌 (Token)**：普通成员填 `MEMBER_TOKEN`，管理员填 `ADMIN_TOKEN`。
   - **上传者备注（可选）**：留空时自动填入当前连接的 LOL 召唤师名。
4. 点击 **保存并测试连接**，确认底部状态栏显示服务端在线与对应角色徽章（`Member` / `Admin`）。

## 本地配置与缓存路径

| 路径 | 说明 |
| --- | --- |
| `%APPDATA%\ZhenxinHex\config.json` | 客户端持久化配置（服务端地址、Token、主题、自动同步、最小化到托盘、上传者备注） |
| `%APPDATA%\ZhenxinHex\roster-cache.json` | 最近一次拉取的名单快照，供离线选人分组与断网兜底使用 |
| `%LOCALAPPDATA%\ZhenxinHex\cache\assets\` | 英雄、装备与召唤师技能 PNG 图标磁盘缓存 |

## 双令牌权限模型

- **`MEMBER_TOKEN`（Member）**：可访问健康检查、身份校验、查看名单与战绩/对局详情、查询已入库 ID、上传对局以及解析自定义房间。
- **`ADMIN_TOKEN`（Admin）**：拥有 Member 全部权限，另可增删改名单玩家、绑定/解绑小号、修改评分规则、手动触发全量重算以及覆写单场有效内战判定。

## 从源码构建

需要安装稳定版 Rust 工具链（Windows 客户端还需 Visual Studio C++ Build Tools）。

```bash
# 代码格式与静态检查
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings

# 运行单元测试与集成测试
cargo test --workspace

# 构建 Windows 桌面客户端 Release 产物
cargo build --release -p zhenxin-app --bin ZhenxinHex

# 构建服务端容器镜像
docker build -f crates/zhenxin-server/Dockerfile -t zhenxinhex-server:local .
```

## 自动化构建与发布

- **CI（`.github/workflows/ci.yml`）**：在 `push` / `pull_request` 到 `main` / `master` 时执行 Linux 后端检查（`fmt` / `clippy` / `test`）、Windows 全 Workspace 检查以及 Docker 镜像健康检查冒烟测试。
- **Release（`.github/workflows/release.yml`）**：推送 `v*` 标签（如 `v0.1.0`）或手动触发时，自动同步 `Cargo.toml` 版本号、打包 Windows 便携包与 `.sha256`、构建并推送多架构（`linux/amd64`、`linux/arm64`）服务端镜像至 GHCR，并生成变更日志发布 GitHub Release。

## 延伸文档

- [架构与算法说明](./docs/ARCHITECTURE.md)
- [服务端部署与运维指南](./docs/DEPLOYMENT.md)
- [开发者协作约定](./CLAUDE.md)

## 开源协议

本项目采用 [MIT License](./LICENSE)。评分数值仅为社区内部自定义对局的相对实力估算，不等同于 Riot 官方排位 MMR。
