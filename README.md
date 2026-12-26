# ZhenxinHex · 英雄联盟自定义对局评分与分组工具

ZhenxinHex 是一套面向熟人开黑与社区内战的纯 Rust 桌面与服务端方案，涵盖自定义对局采集、去重汇总、服务端统一评分、排行榜展示与带约束均衡分组。

> 本文对应 **v0.3.0**。业务接口统一为 `/api/v2`，健康检查保留 `/api/health`。已有 v0.2.0 数据请先阅读[隔离迁移与回退步骤](docs/DEPLOYMENT.md)，不要直接在原库启动新镜像。

## 项目组成

- **桌面客户端（`zhenxin-app`）**：基于 GPUI（`gpui-kit 1.1.0`）原生渲染，采用 44px 融合标题导航栏（左侧栏折叠开关左置、离线态显示「离线快照」徽章）+ 可拖拽调宽/可折叠左侧花名册速切栏（置顶本机账号并与主体分割）+ 中央主舞台（内嵌宽屏详尽对局详情）+ 可拖拽调宽/可折叠右侧多态联动抽屉（房间 / 好友） + 26px 底部状态栏，内置海克斯鎏金深色/浅色双外观与 Windows 系统托盘（关闭最小化到托盘时隐藏窗口并移除任务栏图标，仅保留托盘图标）。
- **同步服务端（`zhenxin-server`）**：基于 Axum 0.8 + SQLite WAL，支持 Docker Compose 部署，提供多人对局聚合去重、名单管理、全量评分重算与双令牌鉴权。
- **共享核心库（`zhenxin-core`）**：共享 REST DTO、枚举和基础类型。正式判定、评分、排序和分组均由服务端执行。
- **本地客户端适配层（`zhenxin-lcu`）**：负责读取本机 LOL 客户端凭据、召唤师信息、好友列表、游戏阶段、自定义房间成员、历史对局（含海克斯强化 `playerAugment1..6`）以及 `zh_CN` 资源映射与图标缓存（LCU 本地优先 + Data Dragon / Community Dragon 兜底）。

## 核心功能

- **战绩查询与评分趋势**：默认查看本机登录账号，支持近 20 / 50 / 100 场或全部、英雄中文名与图标筛选、分页浏览。点击战绩在主舞台查看双方汇总、英雄、装备、海克斯强化、召唤师技能、KDA、参团、输出、承伤和治疗。单局贡献、MVP/SVP 与能力涨跌分开展示，未计分战绩只供复盘。
- **单局贡献与能力**：参团、资源修正输出或有效承压、推塔、阵亡控制决定贡献分。长期能力结合个人超预期表现与本队胜负残差，允许败方加分、胜方扣分。完整数据下胜负权重从 30% 到 50%，取决于实际阵容的赛前均衡度、历史覆盖和连续分队，不奖励使用软件。详见[公式与合成用例](docs/RATING_V2.md)。
- **名单与定级**：多账号归并到同一玩家。首场开始积累能力，0～4 场暂定、5～9 场定级中，名单玩家满 10 场实际计分局进入正式榜。服务端按未取整的能力均值 `μ` 降序排列，相同并列。访客跨局积累能力、参与预测但不公开排名。
- **多种成员添加方式**：
  - **LCU 查找添加**：支持 Riot ID（`gameName#tagLine`）与召唤师名查找，自动清洗复制时携带的不可见控制字符。
  - **好友一键添加**：连接 LOL 客户端后自动拉取好友列表，支持筛选并一键加入名单。
  - **对局详情一键录入**：在主舞台对局详情中直接将非名单玩家一键加入自定义名单并自动刷新当前对局详情。
  - **当前账号手动录入**：连接、切号或登记房间不自动入册。
  - **房间内新面孔录入**：在实时自定义房间中直接将未入名单的玩家加入名单。
- **自动增量同步与去重**：连接 LOL 客户端、切号及对局结束时自动检查服务端已入库 ID，批量去重上传新对局；也支持一键同步全名单近期对局。
- **计分资格**：仅自定义海克斯大乱斗 5v5（`KIWI`、`CUSTOM_GAME`、地图 12、队列 3270），至少 420 秒，无提前投降、身份和胜负结构有效。双方各至少 3 名名单玩家或命中有效赛前登记自动计入，否则须管理员确认。不能手动绕过硬条件。
- **房间与分组**：每 5 秒轮询实时房间，排除机器人与观战位。可单独登记十人内战，30 分钟内开局有效，换人须重登。服务端支持锁边、同队、拆开、临时 ±25 分模拟、多方案和复制。与最均衡方案偏差相差不超过 1 个百分点时优先轮换搭档。手选 2～10 名偶数玩家，非 5v5 只模拟；断网可查看缓存和选人，不重新计算。
- **一致发布**：普通顺序新局自动结算。历史补录、身份修正、资格及规则变化影响历史评分时，管理员先试算、核对差异，再发布。客户端只展示服务端结果。
- **迁移复核**：`rating-audit` 从已迁移、已关闭的隔离副本复算 V1，并用同一批 5v5 比较六种预测方案。工具只输出匿名汇总，不发布榜单。使用方法和指标口径见[离线审计指南](docs/RATING_AUDIT.md)。

## 快速开始

### 1. 启动同步服务端（Docker Compose，全新空目录）

建议将 Compose 的镜像固定到明确发布标签（如 `ghcr.io/jxqg/zhenxinhex-server:v0.3.0`）或核验后的镜像摘要；也可从源码本地构建。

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
   - **成员访问令牌 (Token)**：普通成员填 `MEMBER_TOKEN`。
   - **管理员服务器密钥（可选）**：仅在需要管理功能时填写 `ADMIN_TOKEN`；经服务端校验通过后，顶栏导航才会显示独立的 **管理** 模块（评分规则与重算、玩家信息与多账号维护、对局计入覆写）。
   - **上传者备注（可选）**：留空时自动填入当前连接的 LOL 召唤师名。
4. 点击 **保存并校验**，确认底部状态栏显示服务端在线与对应角色徽章（`Member` / `Admin`）。

## 本地配置与缓存路径

| 路径 | 说明 |
| --- | --- |
| `%APPDATA%\ZhenxinHex\config.json` | 客户端持久化配置（服务端地址、成员令牌 `apiToken`、管理员服务器密钥 `adminToken`、外观主题、自动同步、最小化到托盘、上传者备注、左右侧栏宽度 `railWidth` / `dockWidth`） |
| `%APPDATA%\ZhenxinHex\roster-cache.json` | 最近一次拉取的名单快照，供离线查看和选人，不是计算依据 |
| `%LOCALAPPDATA%\ZhenxinHex\cache\assets\` | 英雄、装备、召唤师技能与海克斯强化 PNG 图标及 `catalog-zh_CN.json` 中文名称映射缓存 |

## 双令牌权限模型

- **`MEMBER_TOKEN`（Member）**：可访问健康检查、身份校验、查看名单与战绩/对局详情、查询已入库 ID、上传对局、解析自定义房间、登记内战、请求分组，以及**新增名单成员**（好友、房间或战绩等手动录入）。
- **`ADMIN_TOKEN`（Admin）**：拥有 Member 全部权限，另可修改/删除玩家、绑定/解绑小号、修改评分规则、审核内战、纠正参赛者、试算和发布历史变更。客户端仅在 **设置 → 管理员服务器密钥** 中填写有效 `ADMIN_TOKEN` 并通过服务端 `GET /api/v2/auth/whoami` 校验后，才展示顶栏独立的 **管理** 模块及对局详情中的覆写操作。

## 从源码构建

需要安装稳定版 Rust 工具链（Windows 客户端还需 Visual Studio C++ Build Tools）。

```bash
cargo fmt --all -- --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace

# 构建 Windows 桌面客户端 Release 产物
cargo build --locked --release -p zhenxin-app --bin ZhenxinHex

# 构建服务端容器镜像
docker build -f crates/zhenxin-server/Dockerfile -t zhenxinhex-server:local .
```

## 自动化构建与发布

- **CI（`.github/workflows/ci.yml`）**：在 `push` / `pull_request` 到 `main` / `master` 时执行 Linux 后端检查、Windows 全 Workspace 检查以及 Docker 镜像健康检查冒烟测试。
- **Release（`.github/workflows/release.yml`）**：推送 `v*` 标签或手动触发时，自动同步 `Cargo.toml` 版本号、构建 Windows 安装包（Inno Setup）与便携包及各自 `.sha256` 校验文件、构建并推送多架构（`linux/amd64`、`linux/arm64`）服务端镜像至 GHCR，并发布 GitHub Release。

## 延伸文档

- [架构与算法说明](./docs/ARCHITECTURE.md)
- [对局贡献分与玩家能力排行方案（V2 规则）](./docs/RATING_V2.md)
- [离线回测、只读校验与指标解释](./docs/RATING_AUDIT.md)
- [服务端部署与运维指南](./docs/DEPLOYMENT.md)
- [开发约定](./CLAUDE.md)

## 开源协议

本项目采用 [MIT License](./LICENSE)。评分数值仅为社区内部自定义对局的相对实力估算，不等同于 Riot 官方排位 MMR。
