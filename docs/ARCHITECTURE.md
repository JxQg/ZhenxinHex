# ZhenxinHex 架构与算法说明

## 1. 整体架构

ZhenxinHex 采用前后端分离、核心逻辑共享的 4-crate Rust Workspace 结构。桌面客户端通过 GPUI 原生渲染窗口，并与本机 LOL 客户端（LCU HTTP API）及同步服务端（Axum REST API）交互。

```mermaid
flowchart LR
    LOL["LOL 客户端 (LCU HTTPS)"] -->|"5s 轮询 / 对局详情 / 房间成员 / 图标"| LCU["zhenxin-lcu"]
    CDN["Data Dragon / Community Dragon"] -.->|"zh_CN 目录与图标兜底"| LCU
    LCU --> RT["zhenxin-app 后台 Tokio 线程"]
    RT <-->|"mpsc 通道 (120ms 泵取)"| UI["zhenxin-app GPUI 主线程"]
    RT -->|"HTTPS / Bearer Token"| SRV["zhenxin-server (Axum 0.8)"]
    SRV --> DB[("SQLite WAL")]
    CORE["zhenxin-core"] --> LCU
    CORE --> SRV
    CORE --> UI
```

### Crate 职责划分

| Crate | 职责 | 关键依赖 |
| --- | --- | --- |
| `zhenxin-core` | 前后端共享 DTO 契约、有效自定义对局判定、OpenSkill（Plackett-Luce）评分引擎、均衡分队求解器 | `serde`, `serde_json`, `thiserror`, `chrono`, `uuid` |
| `zhenxin-lcu` | 读取 Windows `LeagueClientUx.exe` 命令行/lockfile 凭据（非 Windows 为 stub）、纯 HTTP LCU 封装（含 Riot ID 控制字符清洗与 `alias/lookup` 查询、好友列表、`playerAugment1..6` 海克斯采集）、LCU + Data Dragon / Community Dragon 混合资源目录（`GameAssetCatalog`）与图标缓存 | `reqwest` (rustls), `moka`, `regex`, `ntapi`/`winapi` (Windows) |
| `zhenxin-server` | REST API 路由、双 Token 鉴权中间件、SQLite WAL 事务与全量重算、容器化部署 | `axum 0.8`, `rusqlite` (bundled), `subtle`, `tower-http` |
| `zhenxin-app` | GPUI 原生桌面壳层（44px 融合顶栏、左置侧栏开关、可拖拽调宽/可折叠左花名册速切栏与右联动抽屉、26px 底栏）、4 个常规主视图 + 独立管理模块 + 主舞台详尽对局详情、海克斯鎏金深/浅双外观、Windows 系统托盘（隐藏移除任务栏图标）、本地配置与离线名单缓存 | `gpui-kit 1.1.0`, `tray-icon 0.29`, `image`, `raw-window-handle`, `winapi` (Windows), `winresource` |

## 2. 数据库设计（SQLite WAL）

建表脚本位于 `crates/zhenxin-server/migrations/001_init.sql`，初始化时启用 `journal_mode = WAL`、`foreign_keys = ON` 与 `synchronous = NORMAL`。

| 表名 | 用途 | 关键约束与索引 |
| --- | --- | --- |
| `players` | 逻辑玩家实体（一人可绑多号） | `id` 主键，`display_name` 唯一 |
| `player_accounts` | 绑定的 LOL 账号映射 | `puuid` 主键，外键级联删除；部分唯一索引 `one_primary` 保证每人至多一个主号；索引 `owner(player_id)` |
| `matches` | 原始对局与判定状态 | 复合主键 `(platform_id, game_id)`，保存 `raw_detail_json`、`matched_roster_count`、`is_valid_custom`、`manual_override` |
| `match_participants` | 对局参与者检索索引表 | 复合主键 `(platform_id, game_id, participant_id)`；索引 `participant_account(puuid)` 与 `participant_player(resolved_player_id, champion_id)` |
| `player_ratings` | 玩家当前评分与汇总统计快照 | `player_id` 主键，保存 `mu`, `sigma`, `display_score`, `confidence`, `games_count`, `wins`, `losses`, `last_delta`, `stats_json` |
| `match_rating_deltas` | 单场评分变动明细 | 复合主键 `(platform_id, game_id, player_id)`；索引 `delta_player(player_id)` |
| `server_settings` | 服务端持久化配置 | `key` 主键（如 `scoring` JSON、`updatedAt` 时间戳） |

所有写操作（入库、增删玩家、绑/解绑账号、改配置、手工覆写）均在 `Database::run` 事务内执行，并在必要时调用 `recompute_all()` 原子更新 `match_participants.resolved_player_id`、`matches.is_valid_custom`、`player_ratings` 与 `match_rating_deltas`。

## 3. 有效自定义对局判定规则

实现位于 `crates/zhenxin-core/src/eligibility.rs`（`evaluate_match`）：

1. **名单去重统计**：遍历对局参与者，过滤空 `puuid`，通过 `account_to_player` 映射到逻辑 `player_id` 后用集合去重，得到 `matched_roster_count`。
2. **基础资格排除**（任一命中则 `is_eligible_mode = false`）：
   - `game_mode`（转大写）以 `PRACTICE` 或 `TUTORIAL` 开头，或 `queue_id == 3140`（训练/教学模式）。
   - `game_duration < config.min_duration_secs`（默认 `300` 秒）。
   - 任一参与者 `early_surrender == true`（提前投降/重开）。
   - 队伍结构不完整（`complete_teams`）：仅允许 `team_id` 为 `100` 与 `200`，同队胜负需一致，且两队胜负相反。
3. **人数阈值**：`matched_roster_count >= config.min_roster_matches`（默认 `6`，可配置 `1–10`）。
4. **管理员手工覆写**：`manual_override` 为 `Some(true)` 时强制计入，`Some(false)` 时强制排除，`None` 时采用自动判定（`is_eligible_mode && enough`）。

## 4. OpenSkill 评分与表现微调模型

实现位于 `crates/zhenxin-core/src/rating.rs`。

### 基础参数与展示换算

- 初始均值 `DEFAULT_MU = 25.0`，初始标准差 `DEFAULT_SIGMA = 25.0 / 3.0`，比赛方差参数 `BETA = DEFAULT_SIGMA / 2.0`，默认漂移参数 `tau = 0.083`。
- 展示分公式：`display_score = round(display_base + (mu - 25.0) * display_scale)`（默认 `display_base = 1500`，`display_scale = 40.0`）。
- 置信度与定级门槛（`MIN_RANKED_GAMES = 10`）：`0–4` 场为 `Provisional`（暂定），`5–9` 场为 `Settling`（定级中），`10` 场及以上为 `Established`（已定级 / 计入正式排行榜）。OpenSkill 内部评分（`mu` / `sigma`）仍从第 1 场有效内战起正常更新，未满 10 场仅在排行榜中显示为 `定级中 (x/10)` 并排在已定级玩家之后，不影响内部收敛与分队预测。

### 全量重放与 Plackett-Luce 更新

- 所有有效自定义对局按 `(game_creation_ms, game_id, platform_id)` 升序重放。
- 若同一对局内解析出重复的 `player_id`（例如本人小号分饰两角），跳过该局以避免状态自冲突。
- 每次更新前先冻结双方队伍参数：对每位选手执行不确定度漂移 `sigma_t = hypot(sigma, tau)`；未入名单的路人（Guest）以 `(DEFAULT_MU, DEFAULT_SIGMA)` 参与队伍实力估算，但不持久化状态。
- 队伍总实力为 `mu_team = sum(mu)`、`var_team = sum(sigma_t^2 + BETA^2)`；预测胜率为 `pw = sigmoid((winner_mu - loser_mu) / sqrt(var_w + var_l))`。
- 对 `balance_teams` 暴露的预测胜率接口 `predict_win_prob` 使用标准 logistic 缩放 `c = sqrt(bv + rv) * pi / sqrt(3)`。

### 队内表现微调

- 可配置权重 `perf_weight` 默认为 `0.15`（服务端与核心库均钳制在 `[0.0, 0.30]`）。
- 当 `perf_weight > 0` 且队伍人数 `>= 2` 时，对队内每位选手计算 5 项指标的 z-score 均值（`Totals::metrics` 同时算出第 6 项经济占比，供 `PlayerStats.avg_gold_share` 展示，不参与表现微调；`avg_damage_taken_share` 与 `avg_heal_share` 也一并汇总至 `PlayerStats` 供前端展示）：
  1. KDA：`ln(1 + (kills + assists) / max(deaths, 1))`
  2. 参团率：`(kills + assists) / max(team_kills, 1)`
  3. 伤害占比：`total_damage_to_champions / max(team_damage, 1)`
  4. 承伤占比：`total_damage_taken / max(team_damage_taken, 1)`
  5. 治疗量占比：`total_heal / max(team_heal, 1)`
- 各项若队内标准差 `sd >= 1e-9`，按 `(m[col] - mean) / sd / 5.0` 累加；综合微调系数 `bonus` 钳制在 `[-1.0, 1.0]`，胜方按 `1.0 + weight * bonus` 缩放 `mu` 增量，败方按 `1.0 - weight * bonus` 缩放 `mu` 减量；`sigma` 的更新不受 `bonus` 影响。

## 5. 均衡分队求解器

实现位于 `crates/zhenxin-core/src/balance.rs`（`balance_teams`）：

- 仅接受 **2–10 名偶数** 玩家，枚举所有半数子集组合（10 人时共 `126` 组无锁方案）。
- 校验硬性约束：`locked_blue`（锁蓝）、`locked_red`（锁红）、`same_team`（同队）、`split_pairs`（拆开）；冲突或无解时返回明确的中文 `BalanceError`。
- 方案排序键按量化整数顺序比较：`prob_gap`（胜率偏离 50% 程度） → `score_gap`（均分差） → `|blue.spread - red.spread|`（队内分数波动差）。
- 客户端手改临时分数时，按 `mu = DEFAULT_MU + (eff_score - display_base) / display_scale` 反算临时 `mu` 后调用求解器，不影响服务端真实评分。

## 6. 混合资源目录与图标加载管线

实现位于 `crates/zhenxin-lcu/src/assets.rs`（`AssetManager` 与 `GameAssetCatalog`）：

1. **内存缓存**：`moka::future::Cache`（最大 `1024` 条）缓存 PNG 图标字节，`RwLock<GameAssetCatalog>` 缓存英雄/装备/召唤师技能/海克斯中文名与图标路径映射。
2. **本地磁盘缓存**：图标位于 `%LOCALAPPDATA%\ZhenxinHex\cache\assets\{champions,items,spells,augments}\{id}.png`（验证 PNG 文件头）；目录缓存位于 `%LOCALAPPDATA%\ZhenxinHex\cache\assets\catalog-zh_CN.json`。
3. **LCU 优先加载**：通过本地 `lol-game-data/assets/v1/` 读取 `champion-summary.json`、`items.json`、`summoner-spells.json`、`cherry-augments.json`、`kiwi-augments.json` 与对应 PNG。
4. **CDN 兜底**：未连接客户端或本地缺失分类时，回退拉取 Data Dragon `zh_CN`（英雄/装备/召唤师技能）与 Community Dragon `zh_cn`（海克斯目录及图标），校验 PNG 文件头后原子写入磁盘缓存。
5. **GPU 纹理转换**：`zhenxin-app` 收到字节后在 `decode_png_render_image` 中交换 R/B 通道以匹配 GPUI 的 BGRA 纹理顺序。

## 7. GPUI 桌面壳层与并发模型

- **窗口布局**：44px 融合无边框标题导航栏（`TitleBar` + 左置左侧栏折叠开关 + 离线快照徽章 [仅离线时展示] + 内联导航 [战绩 / 名单榜 / 均衡分组 / 管理 (仅管理员密钥校验通过后显示) / 设置] + 全局搜索 + 右侧抽屉折叠开关 + 主题切换） + 可拖拽调宽/可折叠左侧花名册速切栏（默认 `184px`，范围 `148–360px`，顶部置顶本机账号并以分割线隔开花名册主体） + 中央可滚动主舞台（海克斯鎏金深/浅双主题、4px 圆角、1px 分割线，战绩页默认锁定本机账号并在主舞台展开宽屏详尽对局详情） + 可拖拽调宽/可折叠右侧多态联动抽屉（默认 `282px`，范围 `220–480px`，专注实时房间 / LOL 好友一键添加） + 26px 自定义底部状态栏（LCU 阶段 / 同步进度 / 服务端状态与角色徽章）。
- **系统托盘**：基于 `tray-icon 0.29`，内嵌 `assets/tray-icon.png` 并提供「显示主窗口」「立即同步本人战绩」「退出 ZhenxinHex」菜单；开启 `minimizeToTray`（Rust 字段 `minimize_to_tray`）后关闭窗口会调用 Win32 `ShowWindow(SW_HIDE)` 隐藏窗口并从任务栏移除图标，点击托盘左键或菜单「显示主窗口」时通过 `ShowWindow(SW_SHOW)` / `SW_RESTORE` 与 `SetForegroundWindow` 恢复。
- **单向通道模型**：UI 主线程通过 `tokio::sync::mpsc::unbounded_channel` 向后台线程 `zhenxinhex-runtime` 发送 `AppCommand`；后台线程以 `5s` 周期轮询 LCU、拉取好友列表、按配置自动录入当前账号、执行异步 HTTP 与图标任务，通过 `std::sync::mpsc::channel` 推送 `AppEvent`；UI 主线程每 `120ms` 经 `cx.spawn_in` 泵取通道与托盘事件、清理到期瞬态提示并按需触发 `cx.notify()`。

## 8. 成员添加与双令牌权限边界

- **普通成员（`MEMBER_TOKEN`）**：除查询、上传对局与解析房间外，可执行 `POST /api/roster/players` 新增名单成员（覆盖 LCU 查找新增、好友一键添加、自定义房间新面孔录入以及客户端连接时自动加入名单）。
- **管理员（`ADMIN_TOKEN`）**：拥有成员全部权限，另独占玩家编辑/删除、绑定/解绑小号、评分规则修改、手动全量重算以及单场有效内战手工覆写权限。客户端将普通访问令牌（`apiToken`）与管理员服务器密钥（`adminToken`）分离存储：仅当 `adminToken` 非空且通过 `GET /api/auth/whoami` 校验返回 `AuthRole::Admin` 后，才展示顶栏 **管理** 模块（`views/admin.rs`）及对局详情中的覆写操作；所有管理接口请求严格使用独立的 `admin_client` 发送。
- **Riot ID 查找清洗**：`zhenxin-lcu` 与客户端在查询前会剔除从游戏客户端复制时常见的不可见 Unicode 格式/双向隔离控制字符（如 `U+2066` / `U+2069`、`U+200B..=U+200F`、`U+FEFF`），将全角 `＃` 归一化为 `#`，优先调用 `lol-summoner/v1/alias/lookup` 再经 `puuid` 拉取完整召唤师信息，未命中或无 `#` 时回退至 `lol-summoner/v1/summoners?name=...`。
