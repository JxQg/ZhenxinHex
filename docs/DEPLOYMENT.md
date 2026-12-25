# ZhenxinHex 部署与运维指南

本指南介绍如何通过 Docker Compose 部署 `zhenxin-server`、配置双令牌鉴权、挂载 HTTPS 反向代理、备份 SQLite 数据库以及配置桌面客户端。

## 1. 环境准备

- 宿主机安装 Docker 与 Docker Compose 插件（支持 `linux/amd64` 与 `linux/arm64`）。
- 建议准备一个可通过 HTTPS 访问的域名（用于跨公网同步战绩时保护 Bearer Token 与对局数据）。

## 2. 快速部署（Docker Compose）

仓库根目录已提供 `docker-compose.yml` 与 `.env.example`。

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
# 预期输出：{"ok":true,"version":"0.1.0"}
```

验证鉴权接口：

```bash
# 使用 Member Token 校验角色
curl -fsS -H "Authorization: Bearer $MEMBER_TOKEN" http://127.0.0.1:8787/api/auth/whoami

# 使用 Admin Token 校验角色
curl -fsS -H "Authorization: Bearer $ADMIN_TOKEN" http://127.0.0.1:8787/api/auth/whoami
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

## 4. 数据备份与恢复

服务端运行在 SQLite WAL 模式下，数据文件包含 `zhenxinhex.sqlite3`、`zhenxinhex.sqlite3-wal` 与 `zhenxinhex.sqlite3-shm`。容器镜像未内置 `sqlite3` 命令行工具，最稳妥的方式是停止容器后完整打包 `./data` 目录：

### 备份

```bash
docker compose stop server
tar -czf "zhenxinhex-backup-$(date +%Y%m%d).tar.gz" ./data
docker compose start server
```

### 恢复

```bash
docker compose stop server
rm -rf ./data
tar -xzf zhenxinhex-backup-YYYYMMDD.tar.gz
sudo chown -R 10001:10001 ./data
docker compose start server
```

## 5. 桌面客户端连接配置

1. 打开 ZhenxinHex 客户端进入 **设置** 页面。
2. 填写 **服务端地址**（`http://127.0.0.1:8787` 或 `https://hex.example.com`）。
3. 填写对应口令：普通成员填 **成员访问令牌**（`MEMBER_TOKEN` 或通用访问令牌）；管理员如需解锁管理模块，请在 **管理员服务器密钥（可选）** 中额外填写 `ADMIN_TOKEN`。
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
