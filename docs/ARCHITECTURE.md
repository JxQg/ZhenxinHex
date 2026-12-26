# ZhenxinHex 架构与算法说明

> 适用版本：v0.3.0。算法和参数见[评分方案](RATING_V2.md)，迁移与回退见[部署指南](DEPLOYMENT.md)。

## 1. 整体架构

ZhenxinHex 采用前后端分离、共享契约、服务端统一计算的 4-crate Rust Workspace 结构。桌面客户端通过 GPUI 原生渲染窗口，并与本机 LOL 客户端（LCU HTTP API）及同步服务端（Axum REST API）交互。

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
| `zhenxin-core` | 前后端共享 DTO、枚举、采集证据与账号格式校验 | `serde` |
| `zhenxin-lcu` | 读取 Windows `LeagueClientUx.exe` 命令行/lockfile 凭据（非 Windows 为 stub）、纯 HTTP LCU 封装（含 Riot ID 控制字符清洗与 `alias/lookup` 查询、好友列表、`playerAugment1..6` 海克斯采集）、LCU + Data Dragon / Community Dragon 混合资源目录（`GameAssetCatalog`）与图标缓存 | `reqwest` (rustls), `moka`, `regex`, `ntapi`/`winapi` (Windows) |
| `zhenxin-server` | REST API 路由、双 Token 鉴权中间件、SQLite WAL 事务、资格判定、贡献与能力重放、排名、分组、候选发布、容器化部署 | `axum 0.8`, `rusqlite` (bundled), `subtle`, `tower-http` |
| `zhenxin-app` | GPUI 原生桌面壳层（44px 融合顶栏、左置侧栏开关、可拖拽调宽/可折叠左花名册速切栏与右联动抽屉、26px 底栏）、4 个常规主视图 + 独立管理模块 + 主舞台详尽对局详情、海克斯鎏金深/浅双外观、Windows 系统托盘（隐藏移除任务栏图标）、本地配置与离线名单缓存 | `gpui-kit 1.1.0`, `tray-icon 0.29`, `image`, `raw-window-handle`, `winapi` (Windows), `winresource` |

## 2. 数据库设计（SQLite WAL）

v0.2.0 基础表脚本位于 `crates/zhenxin-server/migrations/001_init.sql`，初始化时启用 `journal_mode = WAL`、`foreign_keys = ON` 与 `synchronous = NORMAL`。

| 表名 | 用途 | 关键约束与索引 |
| --- | --- | --- |
| `players` | 逻辑玩家实体（一人可绑多号） | `id` 主键，`display_name` 唯一 |
| `player_accounts` | 绑定的 LOL 账号映射 | `puuid` 主键，外键级联删除；部分唯一索引 `one_primary` 保证每人至多一个主号；索引 `owner(player_id)` |
| `matches` | 原始对局与判定状态 | 复合主键 `(platform_id, game_id)`，保存 `raw_detail_json`、`matched_roster_count`、`is_valid_custom`、`manual_override` |
| `match_participants` | 对局参与者检索索引表 | 复合主键 `(platform_id, game_id, participant_id)`；索引 `participant_account(puuid)` 与 `participant_player(resolved_player_id, champion_id)` |
| `player_ratings` | V1 玩家评分与汇总统计快照 | `player_id` 主键，保存 `mu`, `sigma`, `display_score`, `confidence`, `games_count`, `wins`, `losses`, `last_delta`, `stats_json` |
| `match_rating_deltas` | V1 单场评分变动明细 | 复合主键 `(platform_id, game_id, player_id)`；索引 `delta_player(player_id)` |
| `server_settings` | 服务端持久化配置 | `key` 主键（如 `scoring` JSON、`updatedAt` 时间戳） |

V2 使用 [002_rating_v2.sql](../crates/zhenxin-server/migrations/002_rating_v2.sql) 和启动事务建立独立评分表。迁移不会自动切换旧榜。`players`、`player_accounts` 和 V1 评分明细留作复核；新版名单编辑写入 `roster_people` 和 `roster_accounts`。

| 数据域 | 目标记录与约束 |
| --- | --- |
| 身份 | 评分主体、带版本账号映射、单局纠正；实际身份优先于原账号绑定，历史批次不随删除或解绑消失 |
| 输入 | 赛前登记、战报修订、上传冲突、人工判定、待审变更；已批准输入与待审输入隔离 |
| 批次 | 不可变规则快照、身份与数据修订、基准正式批次、原因、状态、耗时和差异汇总 |
| 结果 | 资格决定、贡献和奖章、能力事件、能力快照、榜单；事件按批次、平台、对局和参赛槽位唯一 |
| 发布 | 生效批次指针、变更及操作审计；失败不覆盖当前结果 |

每场计分局必须有一条资格决定和十条能力事件。按批次保留赛前/赛后 `μ`、`σ`、展示分及涨跌、预测胜率、均衡/历史/重复系数、两项权重和残差、贡献分项、数据质量、状态与原因。榜单、趋势、战绩和分组应引用同一生效批次，不拼接候选结果。

## 3. 采集、身份与业务接口

以下路径均以 `/api/v2` 开头。例外是 `GET /api/health`，它返回服务版本、协议、最低客户端版本和 `ratingState`。`legacy_snapshot` 表示仍在展示 V1 快照；`active` 表示 V2 已生效。旧版业务请求统一返回 `426 CLIENT_UPGRADE_REQUIRED`。

| 调用方 | 方法与相对路径 | 数据流 |
| --- | --- | --- |
| 成员 | `GET /auth/whoami`、`GET /roster`、`POST /roster/players` | 角色、正式排名、定级和主动录入 |
| 成员 | `POST /matches/known-ids`、`POST /matches/ingest` | 查询已收录和待补传项目，按平台和对局去重，限制重复补传 |
| 成员 | `GET /players/{id}/record`、`GET /matches/{platform}/{gameId}` | 战绩、趋势、资格原因、奖章及评分解释 |
| 成员 | `POST /lobby/resolve`、`POST /lobby/balance` | 解析账号身份，传入房间及约束，取回预测和分组 |
| 成员 | `POST /lobby/registrations`、`GET` 或 `DELETE /lobby/registrations/{id}` | 登记内战、查询当前状态或取消尚未过期的未关联登记 |
| 管理员 | `PATCH` 或 `DELETE /roster/players/{id}`、`POST /roster/players/{id}/accounts`、`DELETE /roster/accounts/{puuid}?expectedPlayerId={id}` | 维护名单和账号。解绑时核对编辑区的当前归属，归属变化返回 `409` |
| 管理员 | `GET /admin/reviews`、`GET /admin/guests`、`GET /admin/rating-rules`、`GET /admin/audit` | 审核、访客、规则与审计 |
| 管理员 | `PATCH /admin/matches/{platform}/{id}/decision`、`PUT /admin/matches/{platform}/{id}/participants/{slot}/identity` | 提交资格变更或单局纠正，必须附原因 |
| 管理员 | `POST /admin/rating-runs`、`GET /admin/rating-runs/{id}`、`GET /admin/rating-runs/{id}/diff` | 创建试算、轮询状态、查看逐人差异 |
| 管理员 | `POST /admin/rating-runs/{id}/publish`、`POST /admin/rating-runs/{id}/rollback` | 校验并发布，或发起回退 |

采集端标明版本和字段可用性。服务端跳过重复战报，对同一场缺失字段最多请求 3 次补传。可靠值相互矛盾时，服务端保留原战报，将冲突送审。管理员明确确认或排除并发布后，只关闭提交决定时已记录的冲突。恢复自动判定不会关闭冲突。服务端不采用客户端提供的正式分数、排名或权重。

战绩统计用 `sampleCounts` 说明各项有效场次。KDA 的分子和分母只取击杀、死亡和助攻都可用的对局。某项没有有效样本时显示 `—`，有样本且值为零时显示零。V1 没有分项样本数，沿用旧聚合口径。

身份解析顺序为单局纠正、长期绑定、稳定访客。十个账号和十名实际参赛者分别去重。自定义海克斯 5v5 先过硬条件，再查双方各 3 人、有效十人登记或人工确认。登记取服务端时间，按开局时刻校验 30 分钟有效期；账号集合匹配可换边，不可换人。相似阵容只提示，不改变资格。访客跨局更新但不公开排名，入册后重放归并。

## 4. 评分、重放与发布事务

评分引擎是服务端纯函数，I/O、调度、时间和事务在外层处理。按 `(game_creation_ms, game_id, platform_id)` 升序全量重放。每局冻结赛前状态，计算统一胜率及权重，再算队内贡献与相对预期、团队胜负残差，最后同步更新十人。禁止用赛后数据推算本局权重。

- **贡献**：参团 35%、输出或承压取高 35%、推塔与阵亡控制各 15%。与历史能力和胜负无关。缺塔伤双队停用该项；缺关键表现整场只算原胜负份额；身份或胜负冲突暂停整场。
- **能力**：完整数据下个人 50%～70%、胜负 30%～50%，由实际赛前均衡度、历史可信度与连续分队决定。0～4 场暂定、5～9 场定级中，名单玩家满 10 场按未取整 `μ` 降序，同值并列。`σ` 用于预测和更新，不扣排名分。
- **触发**：普通顺序新局自动结算并发布。历史补录、计分数据修正、身份归并、资格和规则变化进入候选。装备、等级、强化、昵称或备注变化不重估能力。补齐总治疗或补刀只刷新相关统计。只改展示比例也走规则试算，能力均值和排序不变。

```text
短事务冻结输入 → 后台计算 → 写入独立候选 → 完整性检查 → 预览差异
                                                        ↓
正式读取始终指向当前批次 ← 事务切换生效指针 ← 确认并复核基准与输入版本
```

试算状态为 `queued → running → ready → published`，出错标为 `failed`，输入或基准变化标为 `stale`。计算期间不长时间占有数据库连接锁。日常自动发布只读取已批准输入；新局使旧预览失效时重新试算，不沿用上一次确认。管理员核查增减场次、名单、名次、涨跌、奖章及身份变化后才发布历史修订。回退也须确认：无新增输入可切回旧批次，有新增输入则用旧规则重放最新已批准输入。

## 5. 服务端分组与客户端缓存

服务端用正式能力和同一预测函数枚举 2～10 名偶数玩家，先校验锁蓝、锁红、同队和拆开；无解返回明确原因。10 人无锁边去镜像共 126 组，锁边最多检查 252 个方向。与最佳胜率偏差相差不超过 1 个百分点时，优先减少近期重复搭档，再比较预测偏差、队内离散度差和稳定身份排列；保留最均衡选项。临时 ±25 分和非 5v5 只模拟，不写回正式能力。登记、复制和使用方案均无评分奖励。

名单、战绩、详情、房间解析和分组响应都在同一次读事务中取 `runId`、`ruleVersion` 和 `rosterRevision`。即使评分批次未变，名单或可见战报也可能更新。分组请求须带 `runId` 和 `rosterRevision`，不匹配返回 `409`。客户端丢弃版本或阵容不符的响应，刷新后再请求。

`roster-cache.json` 记录 `serverUrl`、`apiVersion`、`ruleVersion`、`runId`、`rosterRevision` 和 `cachedAt`。离线快照仅供查看与手选，不能重新评分、重排或求解。恢复连接后刷新批次。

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
- **单向通道模型**：UI 主线程通过 `tokio::sync::mpsc::unbounded_channel` 向后台线程 `zhenxinhex-runtime` 发送 `AppCommand`；后台线程以 `5s` 周期轮询 LCU、拉取好友列表、响应主动录入请求、执行异步 HTTP 与图标任务，通过 `std::sync::mpsc::channel` 推送 `AppEvent`；UI 主线程每 `120ms` 经 `cx.spawn_in` 泵取通道与托盘事件、清理到期瞬态提示并按需触发 `cx.notify()`。

## 8. 成员添加与双令牌权限边界

- **普通成员（`MEMBER_TOKEN`）**：除查询、上传对局与解析房间外，可执行 `POST /api/v2/roster/players` 新增名单成员（覆盖 LCU 查找新增、好友一键添加、自定义房间新面孔录入、战绩详情与当前账号手动加入名单；连接、切号、登记均不自动入册）。
- **管理员（`ADMIN_TOKEN`）**：拥有成员全部权限，另独占玩家编辑/删除、绑定/解绑小号、评分规则修改、历史试算与发布、单局身份和资格审核权限。客户端将普通访问令牌（`apiToken`）与管理员服务器密钥（`adminToken`）分离存储：仅当 `adminToken` 非空且通过 `GET /api/v2/auth/whoami` 校验返回 `AuthRole::Admin` 后，才展示顶栏 **管理** 模块（`views/admin.rs`）及对局详情中的覆写操作；所有管理接口请求严格使用独立的 `admin_client` 发送。
- **审计边界**：服务端逐请求鉴权。共享令牌只能确认角色，审计保存角色、操作、原因和时间。上传者备注不证明自然人身份。日志不得记录令牌。
- **Riot ID 查找清洗**：`zhenxin-lcu` 与客户端在查询前会剔除从游戏客户端复制时常见的不可见 Unicode 格式/双向隔离控制字符（如 `U+2066` / `U+2069`、`U+200B..=U+200F`、`U+FEFF`），将全角 `＃` 归一化为 `#`，优先调用 `lol-summoner/v1/alias/lookup` 再经 `puuid` 拉取完整召唤师信息，未命中或无 `#` 时回退至 `lol-summoner/v1/summoners?name=...`。
