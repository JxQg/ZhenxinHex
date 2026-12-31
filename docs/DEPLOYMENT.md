# ZhenxinHex 部署与运维指南

本指南介绍如何通过 Docker Compose 部署 `zhenxin-server`、配置双令牌鉴权、挂载 HTTPS 反向代理、备份 SQLite 数据库以及配置桌面客户端。

> **适用版本：v0.7.1。** 第 2 节只适用于全新空库。升级前按第 4 节备份并在隔离副本演练。先升级服务端，再升级客户端。程序升级、评分规则发布和启用赛季是独立操作。

### 从 v0.3.x～v0.7.0 升级

1. 对局间隙暂停写入，按第 4 节备份并在副本演练。记录当前 `runId`、`ruleVersion`、正式名单与场次。重启会清空单进程内的共享房间、候补和会话。
2. 先在隔离副本启动 v0.7.1，检查[迁移 006](../crates/zhenxin-server/migrations/006_auto_recalculation.sql)与重复启动。确认 `/api/health` 返回 `version: 0.7.1`、`apiVersion: 2`，并查询 `GET /api/v2/rating-status`。分别核对启动迁移、自动重算及定时换季后的批次变化。检查原有手工草案仍与正式结果隔离。未启用赛季时，`GET /api/v2/seasons` 应返回 `[]`。已启用时核对原日程。反向代理须透传 `Authorization` 和 `X-Room-Session`，不缓存房间响应，不记录这些请求头。
3. 升级客户端并同步可获取的历史战报。合格且无冲突的乱序补局和符合条件的补报可能改变正式榜，无须再人工试算。先在隔离副本验证，再恢复正式上传。v0.6.x 已支持时间线采集和 V3，但不能切换或管理赛季。旧端的单局判定继续待发布。升级不会自动切换评分规则或启用赛季。
4. 若原服已发布 V3，可跳过此步。需要从 V2 切换时，按 [V3 切换清单](RATING_V3.md#6-交付迁移与回退) 选择第五版试算。API 示例：向 `POST /api/v2/admin/rating-runs` 提交 `{"reason":"核对第五版","ratingProtocol":3,"config":{"algorithm":"v3","minDurationSecs":420}}`。如原服最短时长更高，请保持原值。检查 `GET /api/v2/admin/rating-runs/{id}/diff` 的 `v3` 覆盖、场次、奖章和能力变化；核对后再发布。请求发布和回退时也须带 `ratingProtocol: 3` 及原因。过期批次需重新试算。
5. 如需赛季模式，确认服务端时钟已同步、当前为 V3，按[赛季操作说明](SEASONS.md)试算 S1 并核对预赛季归档场次、起始能力和继承授权后发布。无需赛季时跳过。用隔离副本验证定时换季与停机跨界补执行；可运行 `cargo test --locked --offline -p zhenxin-server --test seasons`。
6. 未启用赛季时可试算回退到 V2。启用后只允许 V3，回退不能改写历史分界。降级程序须先保留现库，再按[回退与灾难恢复](#44-回退与灾难恢复)核对增量及未完成变更。V1 只读快照不提供完整敌友记录，未切换前返回 `400 LEGACY_SNAPSHOT_UNSUPPORTED`。

- **标识的可信范围**：“已上报”基于客户端主动上报，服务端不校验账号归属。共享成员口令的持有者都能提交格式有效的 `puuid`，这不是安装、在线或所有权证明。记录持久保留，不用于鉴权或审计。若确认误报，先停服备份，再在维护事务中仅移除 `client_accounts` 中对应的记录；不要改动名单和评分表，重新上报仍会写入。
- **重试与升级**：客户端在登录、切号或服务端重连时只报告当前账号，不依赖战绩自动同步。网络异常、`408`、`429` 和 `5xx` 每轮按 5、10、20、40、60 秒间隔最多补报 5 次。耗尽后通过 `whoami` 静默探活。若探活时响应体超时或传输中断，继续退避探活，成功后再启动一轮上报。手动同步本人战绩成功不会取消这次探活。若收到完整但格式错误的 JSON，则停止自动重试，请核对服务端版本和代理响应。切号、断线、切服会取消旧任务。旧服务端返回 `404` 或 `426` 时停止自动补报；服务端升级后可在设置中重新测试连接。
- **日志脱敏**：`GET /api/v2/matches/custom` 的 `keyword` 可能包含 Riot ID。应用 HTTP 跟踪只记录方法和路由模板。即使开启 `TRACE`，服务端也过滤包含原始参数的 `axum::rejection` 事件。反向代理、网关与采集器也须移除查询串和实际账号路径参数，勿记录完整请求行、请求体或认证头。验收时用合成关键词检查各层访问日志。总战绩的 `other` 保存非蓝红队伍名单，`winningTeam=null` 表示无法确认胜方。

## 1. 环境准备

- 宿主机安装 Docker 与 Docker Compose 插件（支持 `linux/amd64` 与 `linux/arm64`）。
- 建议准备一个可通过 HTTPS 访问的域名（用于跨公网同步战绩时保护 Bearer Token 与对局数据）。

## 2. 快速部署（Docker Compose）

仓库根目录已提供 `docker-compose.yml` 与 `.env.example`。在独立部署目录中操作时，先把 `image:` 固定到已发布的明确标签或已核验的镜像摘要，防止 `latest` 漂移导致跨大版本误升。未发布版本需自行从源码构建。

### 第一步：生成并填写 `.env`

```bash
cp .env.example .env
```

生成两组彼此独立、不含空格且仅包含可见 ASCII 字符的随机口令（`Config::validate` 会拒绝空值、包含空白或两端相同的口令）：

```bash
# Linux / macOS 示例
openssl rand -base64 32 | tr -d '=+/' | cut -c1-32
openssl rand -base64 32 | tr -d '=+/' | cut -c1-32
```

编辑 `.env`：

```dotenv
MEMBER_TOKEN=<成员只读、上传与录入口令>
ADMIN_TOKEN=<管理员完整权限口令>
DATABASE_PATH=/data/zhenxinhex.sqlite3
BIND_ADDR=0.0.0.0:8787
```

> 不要把 `.env` 提交到代码仓库。需要修改默认端口时，请同步调整 `docker-compose.yml` 的端口映射与 `BIND_ADDR`，或只改宿主机映射端口（例如 `"127.0.0.1:8787:8787"`）。

### 第二步：创建数据目录并设置权限

服务端容器镜像以非 root 用户 `zhenxin`（UID `10001`）运行。在 Linux 宿主机挂载 `./data` 前，先授予写权限，否则 SQLite 建表或创建 `-wal` 与 `-shm` 文件会失败：

```bash
mkdir -p ./data
sudo chown -R 10001:10001 ./data
```

### 第三步：拉取镜像并启动

```bash
docker compose up -d
docker compose ps
docker compose logs -f server
```

默认镜像为 `ghcr.io/jxqg/zhenxinhex-server:latest`。若使用 Fork 仓库自行发布，请把 `docker-compose.yml` 中的 `image:` 改为 `ghcr.io/<owner>/zhenxinhex-server:<tag>`（`owner` 须为小写）。

如需本地从源码构建，取消 `docker-compose.yml` 中 `build:` 段落注释后执行：

```bash
docker compose up --build -d
```

### 第四步：验证健康检查

```bash
curl -fsS http://127.0.0.1:8787/api/health
# 核对 ok、version、apiVersion、minClientVersion 和 ratingState
```

验证鉴权接口（仅在受信任环境中使用已安全注入的环境变量，Compose 的 `.env` 不会自动导入当前 shell）：

```bash
# 使用 Member Token 校验角色
curl -fsS -H "Authorization: Bearer $MEMBER_TOKEN" http://127.0.0.1:8787/api/v2/auth/whoami

# 使用 Admin Token 校验角色
curl -fsS -H "Authorization: Bearer $ADMIN_TOKEN" http://127.0.0.1:8787/api/v2/auth/whoami
```

### Windows 客户端更新签名

稳定版发布流程核对安装包与 `.sha256` 后，通过 `.github/scripts/sign-update.mjs` 生成 `ZhenxinHex-update.json`。该资产把版本、仓库、安装包名、大小和摘要作为一个整体签名。客户端用编译时内置的公钥验签并自行构造下载地址。预发布版不生成稳定版清单。

签名密钥与服务端成员令牌、管理员密钥无关。GitHub Actions 仓库 Secret `UPDATE_SIGNING_KEY` 只存 **Ed25519 PKCS#8 DER 的 Base64**，`.github/update-public-key.txt` 只存匹配的 32 字节原始公钥的 Base64。私钥不得写入仓库、命令行参数或日志。缺少私钥、密钥不匹配或签名自检失败会阻止 GitHub Release 发布。更换公钥前，应先为旧客户端安排可信的迁移路径，否则仅能通过官方直连或手动升级。

本地安装 Node.js 22 后执行 `cargo test --locked -p zhenxin-app node_sign_update_interoperates_with_rust_verifier -- --nocapture`，使用独立临时密钥验证发布脚本和客户端的兼容性，不读取正式私钥。没有 Node.js 时此测试会提示跳过。

**检查与恢复（仅仓库维护者）**：客户端用户和服务端部署者不需要配置签名密钥，也不要把它写入 `.env`。

1. 在 GitHub 仓库 **Settings → Secrets and variables → Actions → Repository secrets** 查找 `UPDATE_SIGNING_KEY`。已存在时不要覆盖。也可用 `gh secret list --repo JxQg/ZhenxinHex` 查看名称和更新时间，不能读回密钥内容。
2. 仅在 Secret 丢失且持有与仓库公钥匹配的私钥备份时，使用 **New repository secret** 恢复。名称填 `UPDATE_SIGNING_KEY`，值填上述单行 Base64，不含 PEM 头尾。也可在本机运行 `gh secret set UPDATE_SIGNING_KEY --repo JxQg/ZhenxinHex`，在隐藏输入提示中粘贴，不要使用命令行明文参数。
3. 在 **Actions → Release Build → Publish GitHub Release** 检查 `Sign stable Windows update manifest` 是否成功，并确认稳定版附件中有 `ZhenxinHex-update.json`。只有这一步使用正式密钥。本地互操作测试不能证明线上 Secret 与公钥匹配。
4. 如果原私钥丢失且没有备份，无法从公钥或 GitHub 恢复原值。不要单独替换 Secret 或关闭验签。需安排公钥迁移，并告知旧客户端用户通过官方直连或手动下载过渡版本。

## 3. HTTPS 反向代理

公网访问场景建议把容器端口绑定到 `127.0.0.1:8787`（如 `"127.0.0.1:8787:8787"`），并在前置反向代理终止 TLS。服务端单次请求体上限为 `16 MB`（`DefaultBodyLimit::max(16 * 1024 * 1024)`），反代配置需要放行相同体积。反向代理应透传 `Authorization` 和 `X-Room-Session`，关闭 `/api/v2/rooms` 缓存，也不要在访问日志中记录请求头。

### Caddy 示例

```text
# Caddyfile
hex.example.com {
    reverse_proxy 127.0.0.1:8787
}
```

### Nginx 示例

```nginx
server {
    listen 443 ssl http2;
    server_name hex.example.com;

    client_max_body_size 16m;
    proxy_read_timeout 60s;

    # 请按实际路径填写 TLS 证书与私钥
    ssl_certificate     /etc/nginx/ssl/cert.pem;
    ssl_certificate_key /etc/nginx/ssl/key.pem;

    location / {
        proxy_pass http://127.0.0.1:8787;
        proxy_http_version 1.1;
        proxy_set_header Host $host;
        proxy_set_header X-Real-IP $remote_addr;
        proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
        proxy_set_header X-Forwarded-Proto $scheme;
    }
}
```

## 4. 备份、隔离迁移与回退

服务端运行在 SQLite WAL 模式下，数据文件包含 `zhenxinhex.sqlite3`、`zhenxinhex.sqlite3-wal` 与 `zhenxinhex.sqlite3-shm`。容器镜像未内置 `sqlite3` 命令行工具，最稳妥的方式是停止容器后完整打包 `./data` 目录：

### 4.1 备份一致性快照

不要在线只复制主文件。也可使用可信的 SQLite 在线备份机制。以下为默认挂载下停机备份示例，在获批维护窗口暂停所有写入，核对项目、目录、可用空间以及当前镜像仍是原版本。

```bash
umask 077
archive="zhenxinhex-backup-$(date -u +%Y%m%dT%H%M%SZ).tar.gz"
docker compose stop server && tar -czf "$archive" ./data && tar -tzf "$archive" >/dev/null && sha256sum "$archive" > "$archive.sha256"
```

任一步失败先排查，不将不完整归档作为恢复点。校验通过后，若只是备份且原部署未变，可用 `docker compose start server` 恢复原服务；最终切换则保持停写。另行安全保存原镜像摘要、部署配置、规则版本、输入修订与正式批次。备份、校验清单和敏感配置分权保存，不能提交仓库或附在报告中。

### 4.2 隔离演练

在受控隔离环境中校验可信归档，解压到全新目录，不覆盖原挂载：

```bash
sha256sum -c "$archive.sha256" && mkdir -m 700 ./rehearsal && tar -xzf "$archive" -C ./rehearsal
```

1. **恢复核验**：核对解出的 `./rehearsal/data`，为容器运行用户授予该副本的读写权限。在宿主机使用 SQLite 工具对副本执行 `PRAGMA integrity_check;`（应为 `ok`）及 `PRAGMA foreign_key_check;`（应无记录）。保留未迁移副本，另用独立副本做失败恢复演练。
2. **隔离服务**：使用独立 Compose 项目、单独配置和全新测试凭据，只映射回环地址的不同端口，只挂载副本，禁用正式客户端同步。核对实际挂载、镜像和网络后再启动。不得让两套服务共享可写数据库，不把生产凭据带入演练。
3. **冻结对照**：用原版本复现原榜和逐局结果。在另一份相同输入上运行目标迁移。只有含 V1 数据的旧库首次迁移时才要求 `ratingState=legacy_snapshot`，已有 V2 正式榜则仍为 `active`。重复启动不应新增迁移批次。在已关闭的迁移副本上运行[离线审计](RATING_AUDIT.md)，有 V1 基线时核对 `v1_verification.available` 和 `consistent` 都为 `true`。基线无法复现、记录缺失或外键异常时停止切换。
4. **管理员先试算**：创建候选批次，按 [V2](RATING_V2.md) 或 [V3](RATING_V3.md) 核对资格、访客、历史字段质量及身份冲突。按当前隔离快照重新统计，逐局解释差异。每场计分 5v5 应有 10 条能力事件，4v4 只复盘。不得用开发库或早期汇总数代替正式验收。
5. **验证隔离与回退**：对照场次、名单与访客、名次、奖章和涨跌。检查试算期间原榜可读、每场十条事件、重复重放一致、并发新局使旧候选过期、发布失败不改正式指针。仅在副本上演练管理员确认、回退、重启和恢复。报告仅保留匿名统计。

### 4.3 维护窗口与发布门槛

以下业务路径均以 `/api/v2` 为前缀。只有隔离迁移、回测、备份恢复和客户端兼容性验收通过，才安排获批切换。

1. 准备同版本安装包、便携包、镜像及回退材料，通知暂停上传。冻结最终输入，重新备份、校验。针对这份最新快照迁移，不能直接发布演练候选或覆盖旧目录。
2. 仅升级程序时，无需手工试算。需要发布规则或待审变更时，先确认自动重算没有积压，再用 `POST /admin/rating-runs` 创建试算。通过 `GET /admin/rating-runs/{id}` 查状态，通过 `GET /admin/rating-runs/{id}/diff` 查差异。核对基准批次、规则、输入修订和身份版本。`stale` 须重新试算和复核，`failed` 先查明原因。
3. **仅在管理员确认后**对手工 `ready` 批次执行 `POST /admin/rating-runs/{id}/publish`。服务端在事务内再次检查版本和自动重算积压。任一校验失败时保留旧榜，不放开写入。禁止直接改库指定排名或指针。
4. 验证 `/api/health` 和两种角色。查询、上传、房间、管理等所有旧版业务入口都应返回 `426 CLIENT_UPGRADE_REQUIRED`，不要只拦身份检查。旧离线缓存无法远程清除，请提醒用户作废并从新版刷新。核实新版榜单、战绩、详情和分组批次一致后，再恢复上传。
5. 恢复上传后，检查首批对局去重、自动发布、排行榜刷新和待审数量。每场计分局应有 10 条能力事件。日志与反馈中不附凭据、原始战报或玩家标识。

#### 自动重算验收

以下步骤只在隔离副本执行，使用合成对局和测试凭据。

1. 记录 `GET /api/v2/rating-status` 的 `runId` 和 `rosterRevision`。验证无积压时顺序新局直接结算，再上传合格的乱序新局和无争议补报。追加顺序新局，核对积压变更合并处理，发布前仍读原榜。完成后应为 `idle`、`pendingCount: 0`，正式读取使用新批次。重复上传不能重复计分。
2. 主动录入有计分历史的访客，或用新版管理端绑定无冲突小号。检查客户端提示重算，完成后历史归于同一评分主体。仅有普通归档历史的录入不应排队。同一对局的重复实际身份不能因归并而计分。
3. 制造战报冲突，核对服务端保留原报，自动任务不消费冲突、身份纠正或规则草案。管理员用最新详情提交单局确认、排除或恢复自动判定。验证过期版本被拒绝，确认不能绕过计分硬条件。用旧端或旧服验证单局判定仍走待发布流程。
4. 有积压时尝试手工历史试算、发布和手动赛季操作，应被拒绝。已定时的换季仍须推进。在隔离副本演练任务失败后的重启与管理员重试：核对仍可读取正式榜，再用 `POST /api/v2/admin/rating-status/retry` 提交 `{"taskId":"当前失败任务的 ID"}`。检查 `error`、`failures` 及最终正式批次，不能将重试回执当成发布完成。

接口响应和状态含义见[自动重算与单局判定](ARCHITECTURE.md#自动重算与单局判定)。

本地合成夹具：`cargo test --locked --offline -p zhenxin-server --test auto_recalculation`。

### 4.4 回退与灾难恢复

- **规则回退**：先暂停发布，保全当前输入与审计。管理员通过 `POST /admin/rating-runs/{id}/rollback` 发起。没有新增输入且版本兼容时可确认切回上一正式批次。已有新增输入时，用上一规则重放最新已批准输入，核对差异后再发布。规则回退不等于撤销自动收录，不用旧库抹掉新战绩。
- **程序降级或首次切换失败**：停写并另存升级后的库。保留已发布结果、未完成的自动变更、手工草案和争议原报。在隔离目录恢复与旧镜像匹配的备份，核对迁移后的上传、录入、单局判定和赛季进度。恢复旧备份会丢失备份后的变更，须先核对能否补回。无法证明完整性时保持维护或只读。禁止让旧二进制直接打开已迁移库。
- **存储损坏**：停止写入并保留现场，在全新目录按 4.2 恢复最近可信快照。核验权限、完整性、规则和批次后，再补齐可恢复增量。确认数据无遗漏且版本匹配后，切换挂载、重建服务并复验健康、鉴权、战绩与榜单。不要删除原目录后原地解压。

## 5. 桌面客户端连接配置

1. 首次打开 ZhenxinHex 时，可在欢迎弹窗输入地址和成员令牌，点击 **连接服务器**。校验成功后自动保存。若已跳过引导或需要更换配置，进入 **设置** 页面。
2. 填写 **服务端地址**（仅根地址，如 `http://127.0.0.1:8787` 或 `https://hex.example.com`，不追加 `/api/v2`）。
3. 填写对应口令：普通成员填 **成员访问令牌**（`MEMBER_TOKEN`）；管理员如需解锁管理模块，请在 **管理员服务器密钥（可选）** 中额外填写 `ADMIN_TOKEN`。
4. 点击 **保存并校验**，确认底部状态栏显示 `服务端在线` 和正确的角色徽章；管理员密钥校验通过后顶栏导航会显示独立的 **管理** 模块。

## 6. 常见问题排查

| 故障现象 | 常见原因与排查建议 |
| --- | --- |
| 启动失败：`口令须为非空且不含空格的可见 ASCII 字符串` 或 `两种口令不能相同` | 检查 `.env` 中 `MEMBER_TOKEN` 与 `ADMIN_TOKEN` 是否已填写、彼此不同且无多余空白字符 |
| 容器启动报错 / SQLite 无法写入 `/data` | Linux 宿主机执行 `sudo chown -R 10001:10001 ./data`，确认非 root 用户 `zhenxin`（UID `10001`）拥有读写权限 |
| `401`（`口令无效或缺失`） | 客户端未填 Token 或与服务端 `.env` 不一致；确认请求头为 `Authorization: Bearer <token>` |
| `403`（`需要管理员权限`） | 调用修改或删除玩家、绑定或解绑小号、改配置、手动重算或覆写对局等接口时，请确认已在 **设置 → 管理员服务器密钥** 填写有效 `ADMIN_TOKEN` 并通过校验 |
| `404`（`未找到记录`） | 目标玩家 ID、PUUID 或对局不存在，请刷新名单后再试 |
| `409`（`名称或账号已存在，或数据约束冲突`） | 新增玩家时 `displayName` 或 `puuid` 重复，或同一对局中 `participantId` 冲突导致事务回滚 |
| 手工操作提示自动重算有积压 | 查 `GET /api/v2/rating-status`，等待队列处理完成。任务失败时由管理员核对错误后按当前 `taskId` 重试 |
| 新客户端连接旧服，不显示自动重算状态 | 旧服没有 `GET /api/v2/rating-status`。单局判定仍按待发布处理。若服务已升级，检查反向代理是否转发 `/api/v2` 再重新校验连接 |
| 上传大批量对局报 `413` 或超时 | 确认反向代理 `client_max_body_size` 不小于 `16m`，并调高 `proxy_read_timeout`（例如 `60s`） |
| `426` | 客户端协议已停用，升级配套客户端并刷新缓存，不绕过检查 |
| 候选批次 `stale` | 基准或输入变化；刷新正式批次，重新试算并审核 |
