# ZhenxinHex 部署与运维指南

本指南介绍如何通过 Docker Compose 部署 `zhenxin-server`、配置双令牌鉴权、挂载 HTTPS 反向代理、备份 SQLite 数据库以及配置桌面客户端。

> **适用版本：v0.3.0。** 第 2 节只适用于全新空库。从 v0.2.0 升级请先执行第 4 节的备份与隔离演练，不要直接在原数据目录上无备份启动新版。客户端与服务端须同步切换。

## 1. 环境准备

- 宿主机安装 Docker 与 Docker Compose 插件（支持 `linux/amd64` 与 `linux/arm64`）。
- 建议准备一个可通过 HTTPS 访问的域名（用于跨公网同步战绩时保护 Bearer Token 与对局数据）。

## 2. 快速部署（Docker Compose）

仓库根目录已提供 `docker-compose.yml` 与 `.env.example`。在独立部署目录中操作，建议先把 Compose 的 `image:` 固定到明确发布标签（如 `ghcr.io/jxqg/zhenxinhex-server:v0.3.0`）或经过核验的镜像摘要，避免因 `latest` 漂移导致跨大版本误升。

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

> 不要将 `.env` 提交到代码仓库。若需修改默认端口，请同步调整 `docker-compose.yml` 中的端口映射与 `BIND_ADDR`（或仅改宿主机映射端口，如 `"127.0.0.1:8787:8787"`）。

### 第二步：创建数据目录并设置权限

服务端容器镜像使用非 root 系统用户 `zhenxin`（UID `10001`）运行。在 Linux 宿主机上挂载 `./data` 前，需提前赋予写权限，否则 SQLite 初始化建表或创建 `-wal` / `-shm` 文件会失败：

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

默认镜像为 `ghcr.io/jxqg/zhenxinhex-server:latest`。若使用 Fork 仓库自行发布，请将 `docker-compose.yml` 中的 `image:` 替换为你自己的 `ghcr.io/<owner>/zhenxinhex-server:<tag>`（`owner` 须为小写）。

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

## 3. HTTPS 反向代理

公网访问场景建议将容器端口绑定到 `127.0.0.1:8787`（例如 `docker-compose.yml` 中改为 `"127.0.0.1:8787:8787"`），并在前置反向代理中终止 TLS。服务端单次请求体上限为 `16 MB`（`DefaultBodyLimit::max(16 * 1024 * 1024)`），反代配置中应放行相应体积。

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
3. **冻结对照**：用原版本复现原榜和逐局结果。在另一份相同输入上运行目标迁移。旧库首次迁移后，`ratingState` 应为 `legacy_snapshot`。重复启动不应新增迁移批次。在已关闭的迁移副本上运行[离线审计](RATING_AUDIT.md)，核对 `v1_verification.available` 和 `consistent` 都为 `true`。V1 结果无法复现、记录缺失或外键异常时停止切换。
4. **管理员先试算**：创建候选批次，按[评分规则](RATING_V2.md)核对资格、访客、历史字段质量及身份冲突。按当前隔离快照重新统计，逐局解释差异。每场计分 5v5 应有 10 条能力事件，4v4 只复盘。不得用开发库或早期汇总数代替正式验收。
5. **验证隔离与回退**：对照场次、名单与访客、名次、奖章和涨跌。检查试算期间原榜可读、每场十条事件、重复重放一致、并发新局使旧候选过期、发布失败不改正式指针。仅在副本上演练管理员确认、回退、重启和恢复。报告仅保留匿名统计。

### 4.3 维护窗口与发布门槛

以下业务路径均以 `/api/v2` 为前缀。只有隔离迁移、回测、备份恢复和客户端兼容性验收通过，才安排获批切换。

1. 准备同版本安装包、便携包、镜像及回退材料，通知暂停上传。冻结最终输入，重新备份、校验。针对这份最新快照迁移，不能直接发布演练候选或覆盖旧目录。
2. 管理员通过 `POST /admin/rating-runs` 创建试算，`GET /admin/rating-runs/{id}` 查询状态，`GET /admin/rating-runs/{id}/diff` 查看差异。核对基准批次、规则、输入修订和身份版本。`stale` 必须重新试算和复核，`failed` 先查明原因。
3. **仅在管理员确认后**对 `ready` 批次执行 `POST /admin/rating-runs/{id}/publish`。切换必须在事务内再次检查版本；任何校验失败保持旧榜，不放开写入。不得直接改库指定排名或指针。
4. 验证 `/api/health` 和两种角色；旧版所有业务入口（查询、上传、房间、管理等）应返回 `426 CLIENT_UPGRADE_REQUIRED`，而非仅拦身份检查。旧离线缓存无法远程清除，告知用户作废并从新版刷新。核实新版榜单、战绩、详情和分组批次一致后恢复上传。
5. 观察首批正常新局的去重、十人事件、自动发布、排行榜刷新、待审数量和后台失败。普通顺序新局自动发布；补录、纠正、归并、规则等影响历史的变更仍需试算确认，不能顺带发布。日志与反馈中不附凭据、原始战报或玩家标识。

### 4.4 回退与灾难恢复

- **规则回退**：先暂停发布，保全当前输入与审计。管理员通过 `POST /admin/rating-runs/{id}/rollback` 发起。没有新增输入且版本兼容时可确认切回上一正式批次；已有新增输入时，用上一规则重放最新已批准输入，检查差异后再发布。不能用旧库抹掉新战绩。
- **首次切换失败**：保持维护或只读，保留候选库及所有新上传。若尚无新增写入，可重新挂载核验过的原库并使用原镜像和配套客户端。若有新增写入，先隔离核对和补回增量；无法证明完整性时不得恢复写入。旧二进制不得直接打开已迁移库。
- **存储损坏**：停止写入并保留现场，在全新目录按 4.2 恢复最近可信快照，核验权限、完整性、规则和批次，再补齐可恢复增量。确认数据无遗漏及版本匹配后切换挂载，重新创建服务并复验健康、鉴权、战绩与榜单。不能删除原目录后原地解压。

## 5. 桌面客户端连接配置

1. 打开 ZhenxinHex 客户端进入 **设置** 页面。
2. 填写 **服务端地址**（仅根地址，如 `http://127.0.0.1:8787` 或 `https://hex.example.com`，不追加 `/api/v2`）。
3. 填写对应口令：普通成员填 **成员访问令牌**（`MEMBER_TOKEN`）；管理员如需解锁管理模块，请在 **管理员服务器密钥（可选）** 中额外填写 `ADMIN_TOKEN`。
4. 点击 **保存并校验**，确认底部状态栏显示 `服务端在线` 和正确的角色徽章；管理员密钥校验通过后顶栏导航会显示独立的 **管理** 模块。

## 6. 常见问题排查

| 故障现象 | 常见原因与排查建议 |
| --- | --- |
| 启动失败：`口令须为非空且不含空格的可见 ASCII 字符串` 或 `两种口令不能相同` | 检查 `.env` 中 `MEMBER_TOKEN` 与 `ADMIN_TOKEN` 是否已填写、彼此不同且无多余空白字符 |
| 容器启动报错 / SQLite 无法写入 `/data` | Linux 宿主机执行 `sudo chown -R 10001:10001 ./data`，确认非 root 用户 `zhenxin`（UID `10001`）拥有读写权限 |
| `401`（`口令无效或缺失`） | 客户端未填 Token 或与服务端 `.env` 不一致；确认请求头为 `Authorization: Bearer <token>` |
| `403`（`需要管理员权限`） | 正在调用修改/删除玩家、绑/解绑小号、改配置、手动重算或覆写对局等接口，请确认已在 **设置 → 管理员服务器密钥** 中填写有效 `ADMIN_TOKEN` 并通过校验 |
| `404`（`未找到记录`） | 目标玩家 ID、PUUID 或对局不存在，请刷新名单后再试 |
| `409`（`名称或账号已存在，或数据约束冲突`） | 新增玩家时 `displayName` 或 `puuid` 重复，或同一对局中 `participantId` 冲突导致事务回滚 |
| 上传大批量对局报 `413` 或超时 | 确认反向代理 `client_max_body_size` 不小于 `16m`，并适当调高 `proxy_read_timeout`（如 `60s`） |
| `426` | 客户端协议已停用，升级配套客户端并刷新缓存，不绕过检查 |
| 候选批次 `stale` | 基准或输入变化；刷新正式批次，重新试算并审核 |
