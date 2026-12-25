# ZhenxinHex · 英雄联盟自定义对局评分与分组工具

ZhenxinHex 是一套面向熟人开黑与社区内战的纯 Rust 桌面与服务端方案，涵盖自定义对局采集、去重汇总、OpenSkill 评分、排行榜展示与带约束均衡分组。

## 项目组成

- **桌面客户端（`zhenxin-app`）**：基于 GPUI（`gpui-kit 1.1.0`）原生渲染，采用 44px 融合标题导航栏（左侧栏折叠开关左置、离线态显示「离线快照」徽章）+ 可拖拽调宽/可折叠左侧花名册速切栏（置顶本机账号并与主体分割）+ 中央主舞台（内嵌宽屏详尽对局详情）+ 可拖拽调宽/可折叠右侧多态联动抽屉（房间 / 好友） + 26px 底部状态栏，内置海克斯鎏金深色/浅色双外观与 Windows 系统托盘（关闭最小化到托盘时隐藏窗口并移除任务栏图标，仅保留托盘图标）。
- **同步服务端（`zhenxin-server`）**：基于 Axum 0.8 + SQLite WAL，支持 Docker Compose 部署，提供多人对局聚合去重、名单管理、全量评分重算与双令牌鉴权。
- **共享核心库（`zhenxin-core`）**：统一维护 REST DTO 契约、有效内战判定规则、OpenSkill（Plackett-Luce）评分引擎与均衡分组求解器。
- **本地客户端适配层（`zhenxin-lcu`）**：负责读取本机 LOL 客户端凭据、召唤师信息、好友列表、游戏阶段、自定义房间成员、历史对局（含海克斯强化 `playerAugment1..6`）以及 `zh_CN` 资源映射与图标缓存（LCU 本地优先 + Data Dragon / Community Dragon 兜底）。

## 核心功能

- **战绩查询与评分趋势**：默认展示本机 LOL 登录账号战绩（左侧花名册同步置顶本机账号并用分割线区隔主体），展示玩家紧凑档案卡片、OpenSkill 评分与 `μ / σ`、置信度（暂定 / 定级中 / 已定级）、五维表现对比条（KDA / 参团率 / 伤害 / 承伤 / 治疗占比）、统计窗口切换（近 20 / 50 / 100 场 / 全部）、英雄中文名与图标筛选、分页对局流；点击对局行后在**中央主舞台**展开宽屏详尽 10 人对局详情，涵盖蓝红阵营汇总、英雄/装备/海克斯/召唤师技能中文名与图标、KDA 与参团率、输出/承伤/治疗对比条、单局表现分与评分变动、MVP/SVP 徽章、非名单玩家一键加入名单及管理员手工覆写。
- **名单排行榜与定级门槛**：拆分为「正式榜」与「定级中」两区，支持一名玩家绑定主号与多个小号（按 `puuid` 归并共享同一评分）；满 **10** 场有效内战后计入正式排行榜，未满 10 场的玩家正常参与 OpenSkill 内部更新并显示 `定级中 (x/10)`。
- **多种成员添加方式**：
  - **LCU 查找添加**：支持 Riot ID（`gameName#tagLine`）与召唤师名查找，自动清洗复制时携带的不可见控制字符。
  - **好友一键添加**：连接 LOL 客户端后自动拉取好友列表，支持筛选并一键加入名单。
  - **对局详情一键录入**：在主舞台对局详情中直接将非名单玩家一键加入自定义名单并自动刷新当前对局详情。
  - **当前账号自动录入**：默认在连接客户端且当前账号不在名单时自动加入（可在设置中关闭），也支持手动点击一键加入。
  - **房间内新面孔录入**：在实时自定义房间中直接将未入名单的玩家加入名单。
- **自动增量同步与去重**：连接 LOL 客户端、切号及对局结束时自动检查服务端已入库 ID，批量去重上传新对局；也支持一键同步全名单近期对局。
- **有效自定义对局判定**：默认命中名单内至少 **6** 名独立玩家（可配置 `1–10`）视为有效内战，自动排除训练/教学模式（`PRACTICE*` / `TUTORIAL*` / `queue_id == 3140`）、短局（默认 `< 300s`）、提前投降及队伍/胜负结构异常的对局；管理员支持单场强制计入/排除或恢复自动判定。
- **房间识别与均衡分组**：
  - **实时房间模式**：每 5 秒轮询 LCU 自定义房间，过滤机器人与观战位，未入名单者标为“新面孔”（默认基准分 `1500`）。
  - **离线选人模式**：基于本地离线名单快照（`roster-cache.json`）勾选 2–10 名偶数玩家完成分组。
  - **约束与预测**：支持锁蓝 / 锁红、同队、拆开、临时加减分（`±25`），输出蓝红预测胜率条、多方案切换及一键复制到剪贴板。

## 快速开始

### 1. 启动同步服务端（Docker Compose）

```bash
cp .env.example .env
# 编辑 .env，填写彼此独立且不含空格的随机强密码：
# MEMBER_TOKEN=<成员只读、上传与录入口令>
# ADMIN_TOKEN=<管理员完整权限口令>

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

### 2. 运行 Windows 桌面客户端

1. 前往 GitHub Releases（[JxQg/ZhenxinHex](https://github.com/JxQg/ZhenxinHex)）下载安装版 `ZhenxinHex-<version>-windows-x64-setup.exe`（推荐）或便携版 `ZhenxinHex-<version>-windows-x64.zip` 及对应 `.sha256` 校验文件。
2. 安装版双击向导完成安装并启动，便携版解压后直接运行 `ZhenxinHex.exe`。
3. 首次打开进入顶栏 **设置** 页面，填写：
   - **服务端地址**：例如 `http://127.0.0.1:8787` 或你的 HTTPS 域名。
   - **成员访问令牌 (Token)**：普通成员填 `MEMBER_TOKEN` 或通用访问令牌。
   - **管理员服务器密钥（可选）**：仅在需要管理功能时填写 `ADMIN_TOKEN`；经服务端校验通过后，顶栏导航才会显示独立的 **管理** 模块（评分规则与重算、玩家信息与多账号维护、对局计入覆写）。
   - **上传者备注（可选）**：留空时自动填入当前连接的 LOL 召唤师名。
4. 点击 **保存并校验**，确认底部状态栏显示服务端在线与对应角色徽章（`Member` / `Admin`）。

## 本地配置与缓存路径

| 路径 | 说明 |
| --- | --- |
| `%APPDATA%\ZhenxinHex\config.json` | 客户端持久化配置（服务端地址、成员令牌 `apiToken`、管理员服务器密钥 `adminToken`、外观主题、自动同步、自动加入名单、最小化到托盘、上传者备注、左右侧栏宽度 `railWidth` / `dockWidth`） |
| `%APPDATA%\ZhenxinHex\roster-cache.json` | 最近一次拉取的名单快照，供离线选人分组与断网兜底使用 |
| `%LOCALAPPDATA%\ZhenxinHex\cache\assets\` | 英雄、装备、召唤师技能与海克斯强化 PNG 图标及 `catalog-zh_CN.json` 中文名称映射缓存 |

## 双令牌权限模型

- **`MEMBER_TOKEN`（Member）**：可访问健康检查、身份校验、查看名单与战绩/对局详情、查询已入库 ID、上传对局、解析自定义房间，以及**新增名单成员**（好友一键添加、自定义房间录入、客户端自动加入）。
- **`ADMIN_TOKEN`（Admin）**：拥有 Member 全部权限，另可修改/删除玩家、绑定/解绑小号、修改评分规则、手动触发全量重算以及覆写单场有效内战判定。客户端仅在 **设置 → 管理员服务器密钥** 中填写有效 `ADMIN_TOKEN` 并通过服务端 `GET /api/auth/whoami` 校验后，才展示顶栏独立的 **管理** 模块及对局详情中的覆写操作。

## 从源码构建

需要安装稳定版 Rust 工具链（Windows 客户端还需 Visual Studio C++ Build Tools）。

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace

# 构建 Windows 桌面客户端 Release 产物
cargo build --release -p zhenxin-app --bin ZhenxinHex

# 构建服务端容器镜像
docker build -f crates/zhenxin-server/Dockerfile -t zhenxinhex-server:local .
```

## 自动化构建与发布

- **CI（`.github/workflows/ci.yml`）**：在 `push` / `pull_request` 到 `main` / `master` 时执行 Linux 后端检查、Windows 全 Workspace 检查以及 Docker 镜像健康检查冒烟测试。
- **Release（`.github/workflows/release.yml`）**：推送 `v*` 标签或手动触发时，自动同步 `Cargo.toml` 版本号、构建 Windows 安装包（Inno Setup）与便携包及各自 `.sha256` 校验文件、构建并推送多架构（`linux/amd64`、`linux/arm64`）服务端镜像至 GHCR，并发布 GitHub Release。

## 延伸文档

- [架构与算法说明](./docs/ARCHITECTURE.md)
- [服务端部署与运维指南](./docs/DEPLOYMENT.md)
- [开发约定](./CLAUDE.md)

## 开源协议

本项目采用 [MIT License](./LICENSE)。评分数值仅为社区内部自定义对局的相对实力估算，不等同于 Riot 官方排位 MMR。
