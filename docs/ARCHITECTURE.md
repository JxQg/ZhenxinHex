# ZhenxinHex 架构与算法说明

> 适用版本：v0.7.1。算法和参数见[评分 V2](RATING_V2.md)、[V3 第五版](RATING_V3.md) 和[赛季模式](SEASONS.md)，迁移与回退见[部署指南](DEPLOYMENT.md)。

## 1. 整体架构

ZhenxinHex 采用前后端分离、共享契约、服务端统一计算的 4-crate Rust Workspace 结构。桌面客户端通过 GPUI 原生渲染窗口，并与本机 LOL 客户端（LCU HTTP API）及同步服务端（Axum REST API）交互。

```mermaid
flowchart LR
    LOL["LOL 客户端（LCU HTTPS）"] -->|"5 s 轮询 / 对局详情 / 房间成员 / 图标"| LCU["zhenxin-lcu"]
    CDN["Data Dragon / Community Dragon"] -.->|"zh_CN 目录与图标兜底"| LCU
    LCU --> RT["zhenxin-app 后台 Tokio 线程"]
    RT <-->|"mpsc 通道（120 ms 泵取）"| UI["zhenxin-app GPUI 主线程"]
    RT -->|"HTTPS / Bearer Token"| SRV["zhenxin-server（Axum 0.8）"]
    SRV --> DB[("SQLite WAL")]
    CORE["zhenxin-core"] --> LCU
    CORE --> SRV
    CORE --> UI
```

### Crate 职责划分

| Crate | 职责 | 关键依赖 |
| --- | --- | --- |
| `zhenxin-core` | 前后端共享 DTO、枚举、采集证据、房间协议、七项荣誉计算和账号格式校验 | `serde` |
| `zhenxin-lcu` | 读取 Windows `LeagueClientUx.exe` 命令行与 lockfile 凭据（非 Windows 为 stub）；封装纯 HTTP LCU 接口（Riot ID 控制字符清洗、`alias/lookup` 查询、好友列表、实时房间和 `playerAugment1..6` 海克斯采集）；维护 LCU 与 Data Dragon / Community Dragon 混合资源目录（`GameAssetCatalog`）及图标缓存 | `reqwest`（rustls）、`moka`、`regex`、`ntapi`/`winapi`（Windows） |
| `zhenxin-server` | REST API 路由、双 Token 鉴权中间件、SQLite WAL 事务、资格判定、贡献与能力重放、排名、分组、候选发布、内存共享房间与容器化部署 | `axum 0.8`、`rusqlite`（bundled）、`subtle`、`tower-http` |
| `zhenxin-app` | GPUI 原生桌面壳层（顶栏舒适 `48 px` / 紧凑 `42 px`、左置侧栏开关、更新入口、可拖拽调宽/折叠的左花名册栏与右联动抽屉、底栏舒适 `30 px` / 紧凑 `26 px`）、6 个常规主视图、独立管理模块、主舞台对局详情、跟随系统/深/浅外观、6 组强调色预设、舒适/紧凑密度、独立浮窗、赛后战报、Windows 系统托盘、本地配置与离线名单缓存 | `gpui-kit 1.1.0`、`tray-icon 0.29`、`image`、`raw-window-handle`、`winapi`（Windows）、`winresource` |

## 2. 数据库设计（SQLite WAL）

v0.2.0 基础表脚本位于 `crates/zhenxin-server/migrations/001_init.sql`，初始化时启用 `journal_mode = WAL`、`foreign_keys = ON` 与 `synchronous = NORMAL`。

| 表名 | 用途 | 关键约束与索引 |
| --- | --- | --- |
| `players` | 逻辑玩家实体（一人可绑多号） | `id` 主键，`display_name` 唯一 |
| `player_accounts` | 绑定的 LOL 账号映射 | `puuid` 主键，外键级联删除；部分唯一索引 `one_primary` 保证每人至多一个主号；索引 `owner(player_id)` |
| `matches` | 原始对局与判定状态 | 复合主键 `(platform_id, game_id)`，保存 `raw_detail_json`、`matched_roster_count`、`is_valid_custom`、`manual_override` |
| `match_participants` | 对局参与者检索索引表 | 复合主键 `(platform_id, game_id, participant_id)`；索引 `participant_account(puuid)` 与 `participant_player(resolved_player_id, champion_id)` |
| `player_ratings` | V1 玩家评分与汇总统计快照 | `player_id` 主键，保存 `mu`、`sigma`、`display_score`、`confidence`、`games_count`、`wins`、`losses`、`last_delta` 和 `stats_json` |
| `match_rating_deltas` | V1 单场评分变动明细 | 复合主键 `(platform_id, game_id, player_id)`；索引 `delta_player(player_id)` |
| `server_settings` | 服务端持久化配置 | `key` 主键（如 `scoring` JSON、`updatedAt` 时间戳） |

V2 使用 [002_rating_v2.sql](../crates/zhenxin-server/migrations/002_rating_v2.sql) 和启动事务建立独立评分表。迁移不会自动切换旧榜。`players`、`player_accounts` 和 V1 评分明细留作复核；新版名单编辑写入 `roster_people` 和 `roster_accounts`。

V3 复用各批次的规则和结果表。`config_json.algorithm` 缺失按 V2，V3 固定为 `v3`，规则号按 `rating-v3.N` 独立分配。`payload_json` 可带 `timeline` 和 `gameEndedInSurrender`。`contribution_json.v3` 是分项及交换证据，`delta_json.event.v3` 是分池、调幅与连胜，`rating_json` 保存连胜历史。旧 JSON 可直接读取。[004](../crates/zhenxin-server/migrations/004_timeline_backfill.sql) 只新增 `timeline_backfill_attempts`，不重写历史输入。

| 数据域 | 目标记录与约束 |
| --- | --- |
| 身份 | 评分主体、带版本账号映射、单局纠正；实际身份优先于原账号绑定，历史批次不随删除或解绑消失 |
| 输入 | 赛前登记、战报修订、上传冲突、人工判定、待审变更；已批准输入与待审输入隔离 |
| 批次 | 不可变规则快照、身份与数据修订、基准正式批次、原因、状态、耗时和差异汇总 |
| 结果 | 资格决定、贡献和奖章、能力事件、能力快照、榜单；事件按批次、平台、对局和参赛槽位唯一 |
| 发布 | 生效批次指针、变更及操作审计；失败不覆盖当前结果 |

[003_client_accounts.sql](../crates/zhenxin-server/migrations/003_client_accounts.sql) 在同一启动事务中创建 `client_accounts`（仅保存曾上报的 `puuid`）与自定义对局时间索引。标识基于客户端主动上报，服务端只校验成员权限和账号格式，不校验账号归属。上报记录与房间会话无关，不触发入册、计分、身份修订或批次发布。`GET /roster` 的 `clientPuuids` 只返回正式名单绑定账号与上报记录的交集；旧响应或快照缺少该字段时视为未确认。

客户端标识上报和战绩同步分别管理重试。补报耗尽后，后台通过 `whoami` 静默探活，收到最终结果前保留已确认的角色与版本。即使手动同步本人战绩成功，也不会取消待执行的重连探活。普通接口和房间接口读取响应体时遇到超时或断流，按瞬时网络错误处理；完整响应的 JSON 解析失败不自动重试。

每场计分局必须有一条资格决定和十条能力事件。按批次保留赛前/赛后 `μ`、`σ`、展示分及涨跌、预测胜率、均衡/历史/重复系数、两项权重和残差、贡献分项、数据质量、状态与原因。榜单、趋势、战绩和分组应引用同一生效批次，不拼接候选结果。

## 3. 采集、身份与业务接口

以下路径均以 `/api/v2` 开头。例外是 `GET /api/health`，它返回服务版本、协议、最低客户端版本和 `ratingState`。`legacy_snapshot` 表示仍在展示 V1 快照；`active` 表示已启用正式评分，具体算法以名单 `ruleVersion` 为准。旧版业务请求统一返回 `426 CLIENT_UPGRADE_REQUIRED`。

| 调用方 | 方法与相对路径 | 数据流 |
| --- | --- | --- |
| 成员 | `GET /auth/whoami`、`GET /roster`、`POST /roster/players` | 角色、正式排名、定级和主动录入 |
| 成员 | `GET /rating-status` | 当前正式批次、名单修订与自动重算状态 |
| 成员 | `GET /seasons`、`GET /seasons/{id}/standings` | 当前发布的赛季摘要和正式季榜单。个人战绩、总战绩、敌友统计可用查询参数 `seasonId` 指定赛季 |
| 管理员 | `POST /admin/seasons/preview`、`GET /admin/seasons/{id}/projection` | 试算 S1 日程、读取换季分数预览 |
| 管理员 | `PATCH /admin/seasons/{id}/schedule`、`POST /admin/seasons/{id}/end` | 设置或取消未来截止时间、立即结束并连续开季 |
| 成员 | `POST /client-accounts/seen` | 请求体为当前登录账号的 `puuid`，重复上报幂等，成功返回 `204` |
| 成员 | `POST /matchups` | 以请求体中的 `puuid` 为视角，返回正式批次的同队与对阵统计；V1 只读快照返回 `400 LEGACY_SNAPSHOT_UNSUPPORTED`，客户端保留错误码并提示先发布 V2 |
| 成员 | `GET /matches/custom` | 全服自定义对局分页、阵容、赛果与计分状态 |
| 成员 | `POST /matches/known-ids`、`POST /matches/ingest` | 查询已收录和待补传项目，按平台和对局去重，限制重复补传 |
| 成员 | `GET /players/{id}/record`、`GET /matches/{platform}/{gameId}` | 战绩、趋势、资格原因、奖章及评分解释 |
| 成员 | `POST /lobby/resolve`、`POST /lobby/balance` | 解析账号身份，传入房间及约束，取回预测和分组 |
| 成员 | `POST /lobby/registrations`、`GET` 或 `DELETE /lobby/registrations/{id}` | 登记内战、查询当前状态或取消尚未过期的未关联登记 |
| 成员 | `POST /rooms/sessions`、`DELETE /rooms/sessions/me` | 创建或注销内存会话；签发后，房间请求除 Bearer 外还需 `X-Room-Session` |
| 成员 | `GET /rooms`、`GET /rooms/{id}` | 同区房间列表、实际席位、共享方案与候补队列 |
| 成员 | `POST /rooms/{id}/queue`、`DELETE /rooms/{id}/queue/me`、`PUT /rooms/{id}/offer`、`PUT /rooms/{id}/rest` | 加入或退出候补、回复叫号、标记休息或释放保留位；房主可指定成员休息 |
| 房主 | `POST /rooms`、`PUT /rooms/{id}/heartbeat`、`DELETE /rooms/{id}` | 发布、续期或关闭房间 |
| 房主 | `POST /rooms/{id}/balance`、`PUT /rooms/{id}/plan`、`POST /rooms/{id}/call` | 自动分队、共享指定试算方案、按排队顺序叫号 |
| 管理员 | `PATCH` 或 `DELETE /roster/players/{id}`、`POST /roster/players/{id}/accounts`、`DELETE /roster/accounts/{puuid}?expectedPlayerId={id}` | 维护名单和账号。解绑时核对编辑区的当前归属，归属变化返回 `409` |
| 管理员 | `GET /admin/reviews`、`GET /admin/guests`、`GET /admin/rating-rules`、`GET /admin/audit` | 审核、访客、规则与审计 |
| 管理员 | `PATCH /admin/matches/{platform}/{id}/decision`、`PUT /admin/matches/{platform}/{id}/participants/{slot}/identity` | 提交单局判定或身份纠正，必须附原因。新版判定可显式申请自动重算，身份纠正仍走手工流程 |
| 管理员 | `POST /admin/rating-status/retry` | 传入 `{"taskId":"…"}`，重试当前失败的自动重算任务 |
| 管理员 | `GET` 或 `POST /admin/rating-runs`、`GET /admin/rating-runs/{id}`、`GET /admin/rating-runs/{id}/diff` | 查询批次列表、创建试算、轮询状态和查看逐人差异 |
| 管理员 | `POST /admin/rating-runs/{id}/publish`、`POST /admin/rating-runs/{id}/rollback` | 校验并发布，或发起回退 |

采集端标明版本和字段可用性。服务端跳过重复战报，对同一场缺失字段最多请求 3 次补传。可靠值相互矛盾时，服务端保留原战报并送审。管理员确认或排除并发布后，只关闭本次判定已核对的冲突。恢复自动判定不会关闭冲突。服务端忽略客户端提交的正式分数、排名或权重。

`known-ids` 请求可声明 `collectorVersion: 3`，时间线补采与详情分别限次。LCU 只提取英雄死亡、塔和水晶事件。服务端按末帧、时序、阵营、槽位和 KDA 核验，不可用时保留详情，不凭未知证据奖励或扣分。只有符合[自动重算边界](#自动重算与单局判定)的补报才能自动发布。试算、发布、回退请求顶层的 `ratingProtocol: 3` 是管理端能力声明，不是 API 路径版本。涉及 V3 时必须提供。

`insights.rs` 在一次读事务内取正式批次和查询结果。敌友统计只查当前账号参加的正式能力事件，排除已纠正为他人的借号局。对方按实际参赛主体合并多账号，普通访客按账号关联，临时访客不关联到借出的账号。同队与对阵均取登录账号的胜负；`winRate` 在 0～1 之间，无样本返回 `null`。统计只用于展示，客户端按请求序号、配置和发布版本丢弃旧结果，切号或断开时清空敌友数据。共享分队板和 Windows 浮窗用 `SharedPlan.accounts` 找到原始账号，按当前正式名单解析行标题。旧方案中的成员账号解绑后，若无访客统计则显示“访客（已解绑）”。主窗口只有统计版本与名单一致时才展示同一主体的胜率。账号改绑、访客入册或改名后，不再将旧方案名称与新主体的胜率混用。

总战绩以 `gameType=CUSTOM_GAME` 为准，不要求 `rated=1`。`keyword` 按玩家名、战报 Riot ID、对局 ID、模式或大区做字面子串查询；可叠加 `status`（`rated`、`review`、`archived`）和 `sinceMs`（含起点）。按开局时间、对局 ID、大区倒序，`page` 从 1 开始，`pageSize` 默认 20、最多 100。客户端在搜索、切回标签和发布刷新时重算相对时间起点，同轮翻页保持起点不变。详情仍使用原单场接口，不读取候选结果。入册反馈按详情抽屉会话隔离，同一局后台刷新不会丢失反馈；关闭、换局或切服时清空。默认玩家重选只关闭从个人战绩打开的详情，不关闭从总战绩或赛后浮窗打开的详情。

列表和搜索共用已发布的单局身份纠正，优先于正式名单归属和原始战报。已纠正的槽位不再按原 Riot ID 命中；稳定访客优先使用批次中的主体名。没有有效计分样本名时，按账号索引取本人最近的已发布修订名，排除待审核补录和账号借给他人的场次。关键词查询先按访客主体去重，计数、分页与展示在同一条 SQL 中共用查得的名称。无关键词时只为当前页补名。名字和标签先去掉首尾空白（含全角空格），再判断是否缺失。临时访客仅显示“单局临时访客”。未纠正槽位没有名字时可按“访客 {槽位号}”搜索，缺少标签时不拼接 `#`。`CustomMatchSummary` 的 `blue`、`red` 分别对应队伍 `100`、`200`，其余参与者归入 `other`（旧响应缺省为空）。仅在双方均有人、无其他队伍、所有胜负证据均可用且一致时返回 `winningTeam`，否则为 `null`。HTTP 请求跟踪仅记录方法和路由模板，不记录实际路径参数或查询串。服务端过滤 `axum::rejection` 事件，防止提取失败时在 `TRACE` 日志中输出原始参数。

战绩统计用 `sampleCounts` 说明各项有效场次。KDA 的分子和分母只取击杀、死亡和助攻都可用的对局。某项没有有效样本时显示 `—`，有样本且值为零时显示零。V1 没有分项样本数，沿用旧聚合口径。

身份解析顺序为：单局纠正、长期绑定、稳定访客。十个账号和十名实际参赛者分别去重。自定义海克斯 5v5 先过硬条件，再查双方各 3 人、有效十人登记或人工确认。登记取服务端时间，按开局时刻校验 30 min 有效期；账号集合匹配可换边，不可换人。相似阵容只作提示，不改变资格。访客跨局更新但不公开排名，入册后重放归并。

## 4. 评分、重放与发布事务

[迁移 005](../crates/zhenxin-server/migrations/005_seasons.sql) 为各评分批次分别保存 `rating_run_seasons`、`match_season_assignments`、`season_rating_snapshots`。`seasons` 视图只指向已发布批次，未启用时为空。V3 除最短时长外的参数固定，最短时长逐季保存。`rating_snapshots` 仍是当前季投影；历史统计、趋势、阵容和计分事件按批次与赛季同时限定。调度器使用写事务在到期时推进日程，启动及战报入库前也检查一次。

[迁移 006](../crates/zhenxin-server/migrations/006_auto_recalculation.sql) 新增持久化自动重算任务及任务与变更的关联。任务与变更在同一事务登记。服务端只允许一个未完成任务，不从编辑区整体取数据作为自动发布输入。

启用赛季后先按推算结束时间 `[startMs, endMs)` 归季，再在每一季内按原开局顺序重放。自动重算可以修订符合条件的往季结果及后续继承，不纳入手工草案。切换前按季核对事件链、初始分、定级、统计和当前投影。整个批次一次发布，回退不能改变已发生的分界。

评分引擎是服务端纯函数，I/O、调度、时间和事务在外层处理。按 `(game_creation_ms, game_id, platform_id)` 升序全量重放。每局冻结赛前状态，计算统一胜率及权重，再算队内贡献与相对预期、团队胜负残差，最后同步更新十人。禁止用赛后数据推算本局权重。

- **V2**：参团 35%、输出或承压取高 35%、推塔与阵亡控制各 15%。能力中个人 50%～70%、胜负 30%～50%，由赛前均衡度、历史可信度与连续分队决定。
- **V3**：`scoring/performance_v3.rs` 计算基础贡献和全局事件、末段修正。按未取整最终贡献发奖。`scoring/skill_v3.rs` 只读基础贡献，在共同分池上调幅 ±30%，最大余数分配整数。连胜奖励与能力分离。仅胜负局没有个人调幅和奖章。试算差异 `v3` 汇总计分、时间线、控制、仅胜负场次和末段触发次数。切榜前校验分池、涨跌方向与明细一致性。
- **共同约束**：缺塔伤双队停用该项，身份或胜负冲突暂停整场。0～4 场暂定、5～9 场定级中，名单玩家满 10 场按未取整 `μ` 降序，同值并列。`σ` 用于预测和更新，不扣排名分。
- **仅展示变化**：装备、等级、强化、昵称或备注变化不重估能力。补齐总治疗或补刀只刷新相关统计。只改展示比例仍走规则试算，能力均值和排序不变。

### 自动重算与单局判定

| 变更 | v0.7.1 处理方式 |
| --- | --- |
| 首次同步且合格、无冲突的对局 | 无积压时顺序新局直接结算。有积压时顺序新局并入队列。乱序补局按原时序重放。预赛季仍只供复盘 |
| 已有战报的无争议补齐 | 只补缺失且经校验的证据。符合自动条件的计分修订加入队列。重复包不重复计分，纯展示补齐不触发能力重算 |
| 主动录入名单、管理员绑定小号 | 不影响评分历史时无需重算。无冲突的纯新增在符合自动应用条件且影响历史时，后台重放并归并历史，不直接相加分数。例如原先名单人数为 2 对 3 的对局，录入后变为 3 对 3，且满足硬条件、无争议时，可重新判为计分。绑定导致同一场出现重复实际身份时须拒绝 |
| 管理员新版单局判定 | 校验通过后加入自动队列。确认内战不能绕过模式、时长、提前投降、阵容、身份或胜负硬条件，也不能让预赛季战报计分 |
| 战报冲突、资格仍不明、单局身份纠正、影响历史的解绑或删除、规则变更及其他手工草案 | 继续待审或走手工试算、核对差异、发布。自动重算不能顺带应用这些草案。争议保留原报与冲突证据，不用补报覆盖正式输入 |

后台合并积压的自动变更，基于当前正式规则和输入重放。自动发布仅消费列入任务的变更，不消费手工候选。V1 只读快照仍须先由管理员试算并发布正式评分。计算、重试及失败期间，正式读取仍使用最近一次发布的批次。积压期间禁止手工历史试算（含规则回退试算）、发布及手动赛季操作。已发布的定时换季仍按日程推进。

最后一次变更后等待 2 秒，最晚在首项入队 10 秒后领取任务。积压时收到顺序新局则提前唤醒。领取、读取快照、计算、发布分开执行，计算期间不持有 SQLite 写锁。父批次、输入修订、名单修订或赛季边界变化会使结果失效并重新排队。失败后分别等待 5、15、60 秒重试；第四次失败保留任务，等待管理员重试。重启会重新排队未完成的 `running` 任务，不会清空失败状态。

添加成员或绑定账号后，开启自动同步的客户端按账号去重补采最近两页（最多 100 场），每 20 场上传一批。补采与其他同步串行，不重复同步整份名单。服务端不依赖补采成功，仍会重放已有战报。客户端有自动任务时每 2 秒查询状态，无任务时每 30 秒刷新名单；赛后浮窗在 120 秒内等待本局正式结果。

`GET /rating-status` 与管理员的 `POST /admin/rating-status/retry` 返回相同结构：`{runId, rosterRevision, autoRecalculation:{taskId, status, pendingCount, lastSuccessAt, error, failures}}`。顶层 `runId` 和 `rosterRevision` 是当前正式读取基准，不是任务预计发布的版本。

| `status` | 客户端与运维行为 |
| --- | --- |
| `idle` | 没有待处理任务。若正式版本变更，刷新名单、榜单、战绩与分组依据 |
| `queued`、`running`、`retrying` | 已排队、正在计算或正在重试。继续展示已发布结果，不能将收到回执视为发布完成 |
| `failed` | 保留正式结果与未完成变更。管理员查看 `error`、`failures`，排查后按当前 `taskId` 重试 |

新版管理端先以管理员身份读取 `GET /matches/{platform}/{gameId}`，再向原判定 `PATCH` 提交 `manualOverride`、`reason`、`autoApply: true` 和详情中的 `runId`、`rosterRevision`、`reviewRevision`。`manualOverride` 分别用 `true` 确认内战、`false` 排除、`null` 恢复自动判定。版本过期返回 `409`，应重新读取、核对并确认，不能覆盖新出现的争议。旧端省略 `autoApply` 时继续走原 stage 流程，返回待发布判定，不加入自动队列。

上传、录入、名单和对局详情可附 `autoRecalculation`。客户端使用任务状态和战绩行的 `recalculating` 标记区分“已收录，正在自动重算”“待审核或待发布”与“已生效”。重算期间可展示战报，但评分和分队仍用正式结果。

新版客户端连接旧服时，状态接口返回 `404` 则沿用名单刷新。管理员详情缺少 `reviewRevision` 时，按旧契约提交待发布判定。不能把临时网络错误当成旧服，也不能把缺少任务回执当成自动发布成功。

### 手工试算与发布

```text
短事务冻结输入 → 后台计算 → 写入独立候选 → 完整性检查 → 预览差异
                                                        ↓
正式读取始终指向当前批次 ← 事务切换生效指针 ← 确认并复核基准与输入版本
```

手工试算状态为 `queued → running → ready → published`，出错标为 `failed`，输入或基准变化标为 `stale`。计算期间不长时间占用数据库连接锁。自动发布或其他输入变化使旧预览失效时，必须重新试算并核对差异。管理员核查增减场次、名单、名次、涨跌、奖章及身份变化后才发布历史修订。回退同样需要确认：无新增输入可切回旧批次，有新增输入则用旧规则重放最新已批准输入。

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

- **窗口布局**：
  - 顶栏（`ui/titlebar.rs`）：融合无边框 `TitleBar`，舒适高 `48 px`、紧凑高 `42 px`。左侧依次是 Logo、应用名（离线时显示“离线快照”徽章）、左侧栏折叠开关和主导航标签（战绩 / 总战绩 / 敌友胜率 / 排行榜 / 房间分队 / 管理 [仅管理员密钥校验通过后显示] / 设置）；右侧依次是更新入口、右侧抽屉折叠开关和外观切换。
  - 左侧花名册栏（`ui/sidebar.rs`）：支持拖拽调宽和折叠，默认 `236 px`，范围 `188 px～360 px`。顶部内置搜索框并置顶本机账号，主体展示排名和客户端自报标识。
  - 中央主舞台：最小宽度 `420 px`，支持滚动。战绩页默认锁定本机账号，并在主舞台展开宽屏对局详情。界面支持跟随系统、深色和浅色模式，内置 6 组强调色预设，提供舒适与紧凑两档显示密度。
  - 右侧多态联动抽屉（`ui/dock.rs`）：支持拖拽调宽和折叠，默认 `268 px`，范围 `220 px～480 px`。提供“房间”和“好友”两个页签。
  - 底部状态栏（`ui/statusbar.rs`）：舒适高 `30 px`、紧凑高 `26 px`，分三区展示 LCU 阶段、同步进度、服务端状态与角色徽章。
- **系统托盘**：基于 `tray-icon 0.29`，内嵌 `assets/tray-icon.png`，提供“显示主窗口”“立即同步本人战绩”和“退出 ZhenxinHex”菜单。开启 `minimizeToTray`（Rust 字段 `minimize_to_tray`）后，关闭窗口会调用 Win32 `ShowWindow(SW_HIDE)` 隐藏窗口并移除任务栏图标。点击托盘左键或菜单“显示主窗口”时，通过 `ShowWindow(SW_SHOW)` / `SW_RESTORE` 与 `SetForegroundWindow` 恢复窗口。
- **单向通道模型**：UI 主线程通过 `tokio::sync::mpsc::unbounded_channel` 向后台线程 `zhenxinhex-runtime` 发送 `AppCommand`。后台线程每 `5 s` 轮询 LCU、拉取好友列表、响应主动录入请求并执行异步 HTTP 与图标任务，再经 `std::sync::mpsc::channel` 推送 `AppEvent`。UI 主线程每 `120 ms` 经 `cx.spawn_in` 泵取通道与托盘事件，清理到期瞬态提示并按需触发 `cx.notify()`。

## 8. 共享房间、协作与荣誉口径

- **共享房间内存状态机（`crates/zhenxin-server/src/rooms/`）**：房间目录、分队方案、候补队列和会话只保存在单个服务端进程内存中，不写入 SQLite，重启即清空。路由挂载于 `/api/v2/rooms`，单路由请求体上限 `32 KB`，会话 TTL `120 s`（上限 512），房间上限 32，单房队列上限 64，并发分队信号量为 4。除 Bearer Token 外，除签发会话外的房间请求还需携带 `X-Room-Session`。
- **客户端协作、浮窗与更新管线**：`community.rs` 与 `room_session/` 管理房间发布、换边留位和排队补位；`overlay/` 渲染跟随前台 LOL 客户端窗口的独立浮窗并在游戏中隐藏；`postgame.rs` 展示赛后十人战报；`welcome.rs` 提供首次启动连接引导；`updater/` 实现直连优先、签名清单 `ZhenxinHex-update.json` 下载与 Ed25519 内置公钥验签。
- **七项对局荣誉（`crates/zhenxin-core/src/honors.rs`）**：仅基于完整 5v5 的十人数据计算全场第一，依次为经济、补刀（含野怪）、击杀、助攻、承受伤害、控制时长（`timeCCingOthers` 原值）和总治疗。某项需要十人数据均可用且最高值为正；正值并列者均可获得。荣誉仅作展示，不影响评分。

## 9. 成员添加与双令牌权限边界

- **普通成员（`MEMBER_TOKEN`）**：除查询、上传对局与解析房间外，可调用 `POST /api/v2/roster/players` 新增名单成员（含 LCU 查找新增、好友一键添加、房间新面孔录入、战绩详情与当前账号手动加入名单）。连接、切号和登记均不自动入册。
- **管理员（`ADMIN_TOKEN`）**：拥有成员全部权限，另独占玩家编辑/删除、绑定/解绑小号、评分规则修改、历史试算与发布、单局身份和资格审核权限。客户端分开保存普通访问令牌（`apiToken`）和管理员服务器密钥（`adminToken`）。只有 `adminToken` 非空且通过 `GET /api/v2/auth/whoami` 返回 `AuthRole::Admin` 后，才展示顶栏 **管理** 模块（`views/admin.rs`）与对局详情中的覆写操作。管理请求固定使用独立的 `admin_client` 发送。
- **审计边界**：服务端逐请求鉴权。共享令牌只能确认角色，审计日志记录角色、操作、原因和时间。上传者备注不证明自然人身份。日志不得记录令牌。
- **Riot ID 查找清洗**：`zhenxin-lcu` 和客户端在查询前会剔除从游戏客户端复制时常见的不可见 Unicode 控制字符（如 `U+2066`、`U+2069`、`U+200B..=U+200F`、`U+FEFF`），把全角 `＃` 转为 `#`。查找时先调用 `lol-summoner/v1/alias/lookup`，再按 `puuid` 拉取完整召唤师信息；未命中或无 `#` 时回退到 `lol-summoner/v1/summoners?name=...`。
