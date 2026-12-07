# Docker Compose

使用 Docker Compose 在一台 Linux 服务器上运行一个完整、免费的 OneUptime 实例。本页带你从一台全新的服务器走到一个运行中的实例，然后介绍 HTTPS、生产环境加固、备份、更新和卸载。如果要开发 OneUptime 本身的代码，请参阅 [本地开发](/docs/installation/local-development)。

:::cards
- [安装 OneUptime](#安装-oneuptime): 从全新服务器到第一个账号，共五步。
- [设置 HTTPS](#设置-https): 让 OneUptime 获取证书，或在前面放置你自己的代理。
- [生产环境检查清单](#生产环境检查清单): 真实流量到来之前需要确定的事项。
- [更新 OneUptime](#更新-oneuptime): 升级到最新版本。
:::

## 工作原理

Docker Compose 把 OneUptime 的每个部分作为容器运行在你的服务器上。所有流量都从 `ingress` 容器进入，再由它路由到 `app`。应用把数据保存在 PostgreSQL、ClickHouse 和 Valkey 中。内置的探测器执行监视器的检查，并通过 ingress 回报结果。

```mermaid title="Docker Compose 部署"
flowchart TB
    Users["用户和代理"]
    Proxy["你的反向代理<br/>（可选）"]
    Targets["你监控的站点"]
    subgraph Server["你的服务器"]
        Ingress["ingress"]
        App["app"]
        Probe["probe-1"]
        Runner["global-runner"]
        subgraph Data["数据存储"]
            direction LR
            PG[("postgres")]
            CH[("clickhouse")]
            VK[("valkey")]
        end
    end
    Users -->|HTTPS| Proxy
    Proxy -->|HTTP| Ingress
    Users -.->|"不经代理"| Ingress
    Ingress --> App
    App --> PG
    App --> CH
    App --> VK
    Probe -->|结果| Ingress
    Runner -->|任务| App
    Probe -->|检查| Targets
    Data ~~~ Probe
    Data ~~~ Runner
```

| 服务 | 镜像 | 作用 |
| --- | --- | --- |
| `ingress` | `oneuptime/nginx` | 接收端口 80 和 443 上的所有流量，并路由到应用。当 OneUptime 管理证书时提供 HTTPS。 |
| `app` | `oneuptime/app` | 仪表板、API、状态页面、遥测数据接收和后台任务进程。 |
| `probe-1` | `oneuptime/probe` | 执行监视器检查的全局探测器。它使用主机网络。 |
| `global-runner` | `oneuptime/runner` | 内置的全局 Runner，为所有项目运行运行手册的 JavaScript 步骤和 OneUptime AI 的代码修复。 |
| `postgres` | `postgres:17` | 配置和状态：监视器、事件、用户。保存在 `postgres` 卷中。 |
| `clickhouse` | `clickhouse/clickhouse-server:26.7.38.18` | 遥测数据：日志、指标、追踪和异常。保存在 `clickhouse` 卷中。 |
| `valkey` | `valkey/valkey:9.1-alpine` | 缓存和队列。除非设置 `VALKEY_APPEND_ONLY=yes`，它不在磁盘上保存任何数据；设置后，排队的作业和已接收的遥测数据会保存在 `valkey` 卷中，重启后仍然保留。 |

新安装运行 `postgres:17`：`npm start` 会在 PostgreSQL 首次启动之前，在 `config.env` 中设置 `POSTGRES_VERSION=17`。`config.env` 中没有 `POSTGRES_VERSION` 的安装运行 `postgres:15`，直到 `npm run upgrade-postgres` 把它迁移到 PostgreSQL 17 和 `postgres-17` 卷，如[将 PostgreSQL 升级到更新的主要版本](#将-postgresql-升级到更新的主要版本)所述。独立快速开始运行 `postgres:15`。

> [!NOTE]
> `valkey` 服务运行 [Valkey](https://valkey.io)，即 Redis 7.2 的 BSD 许可分支，通过 `config.env` 中的 `VALKEY_*` 设置进行配置。任何支持 Redis 协议的服务器都可以使用——如果你愿意，可以把 `VALKEY_HOST` 指向托管的 Redis。这些设置在 13.0.0 之前名为 `REDIS_*`；旧名称仍然会被读取，容器仍然响应主机名 `redis`，而且 `npm run update` 不会改写它们，因此较旧的 `config.env` 无需修改。

对于大规模生产环境，或需要高可用性时，请改用 Kubernetes 上的 [Helm chart](https://artifacthub.io/packages/helm/oneuptime/oneuptime)：Docker Compose 在一台服务器上为每个服务只运行一个副本。要把一个安装连同它的数据和密钥一起迁移过去，请参阅[迁移 OneUptime](/docs/installation/move)。

## 要求

根据要在服务器上运行的内容选择服务器规格。决定内存和磁盘用量的是遥测数据（日志、指标、追踪）；了解数据量后，请参阅 [规模与容量规划](/docs/installation/sizing)。

| | 推荐 | 家庭实验室最低配置 |
| --- | --- | --- |
| **内存** | 16 GB | 8 GB |
| **CPU** | 8 核 | 4 核 |
| **磁盘** | 400 GB | 20 GB |
| **系统** | Ubuntu 22.04，或其他基于 Debian、Ubuntu 或 RHEL 的 Linux | 相同 |
| **架构** | x86-64（`amd64`）或 ARM（`arm64`） | 相同 |

家庭实验室最低配置适合个人和实验用途——有些用户在 Raspberry Pi 上运行 OneUptime。

Docker 把 OneUptime 的数据库保存在它的数据根目录 `/var/lib/docker` 下，除非你移动它，否则这个目录位于系统盘上。如果服务器的大容量磁盘是另一块磁盘，请在首次启动之前参阅[把 OneUptime 的数据放到单独的磁盘上](#把-oneuptime-的数据放到单独的磁盘上)。

你还需要：

- **Docker** 以及 **Docker Compose v2** 插件（即 `docker compose` 命令）。
- **Git**，用于获取 OneUptime。
- **Node.js 和 npm**，用于运行封装 Docker Compose 的 `npm start` 和 `npm run update` 脚本。
- 服务器上**空闲的端口 80、443 和 4317**。下表列出了 OneUptime 在主机上使用的每个端口。

| 主机端口 | 使用者 | 设置 | 用途 |
| --- | --- | --- | --- |
| 80 | `ingress` | `ONEUPTIME_HTTP_PORT` | 仪表板、API、遥测数据接收和 Let's Encrypt 验证。 |
| 443 | `ingress` | `STATUS_PAGE_HTTPS_PORT` | 当 OneUptime 管理证书时为实例提供 HTTPS，并为自定义域名上的状态页面和仪表板提供 HTTPS。 |
| 4317 | `ingress` | `ONEUPTIME_OTLP_GRPC_PORT` | 基于 gRPC、不带 TLS 的 OTLP，来自 OpenTelemetry 导出器和你自己的代理。将该设置留空即可关闭此端口。请参阅[通过 gRPC 发送 OTLP](#通过-grpc-发送-otlp)。 |
| 5400 | `postgres` | `DATABASE_PUBLISHED_PORT` | 让 `npm run backup` 和 `restore.sh` 从服务器本机访问 PostgreSQL。它只发布在 `127.0.0.1` 上。 |
| 3874 | `probe-1` | `GLOBAL_PROBE_1_PORT` | 探测器自身的服务器。服务器之外不需要访问它。 |
| 5140，UDP 和 TCP | `probe-1` | `GLOBAL_PROBE_1_SYSLOG_RECEIVER_PORT` | 来自你的网络设备的 syslog。请参阅[网络事件](/docs/monitor/network-events)。 |
| 2055、4739 和 6343，UDP | `probe-1` | `GLOBAL_PROBE_1_NETFLOW_RECEIVER_PORT`、`GLOBAL_PROBE_1_IPFIX_RECEIVER_PORT`、`GLOBAL_PROBE_1_SFLOW_RECEIVER_PORT` | 来自你的网络设备的 NetFlow、IPFIX 和 sFlow。请参阅[网络流量](/docs/monitor/network-traffic)。 |
| 162，UDP | `probe-1` | `GLOBAL_PROBE_1_SNMP_TRAP_RECEIVER_PORT` | SNMP trap。探测器没有使用 1024 以下端口的权限，因此在大多数服务器上它无法打开这个端口：请设置一个 1024 以上的端口，例如 `1162`，并把你的设备的 trap 发送到那里。请参阅[网络设备监控](/docs/monitor/network-device-monitor)。 |

`probe-1` 使用主机的网络，因此它会在服务器的每个地址上监听 syslog、流记录和 SNMP trap。请通过防火墙只让你的网络设备访问这些端口。要关闭某个接收器，请在 `config.env` 中把它的设置设为 `false`，然后运行 `npm start`：`GLOBAL_PROBE_1_SYSLOG_RECEIVER_ENABLED`、`GLOBAL_PROBE_1_NETFLOW_RECEIVER_ENABLED`（全部三个流端口）或 `GLOBAL_PROBE_1_SNMP_TRAP_RECEIVER_ENABLED`。设为 `0` 的流端口只关闭该端口。低内存覆盖配置 `docker-compose.low-ram.yml` 会关闭 syslog 接收器和流收集器。

这些端口不必空闲。当其他程序占用了其中一个端口时，相应的接收器保持关闭，OneUptime 的其余部分照常运行。探测器的日志会说明它无法打开哪个端口，`npm run doctor` 会指出用来更改该端口的设置。

另有一个安装过程的 [视频演示](https://youtu.be/j1SWmMW2oL4)。

## 安装 OneUptime

在全新的 Ubuntu、Debian 或基于 RHEL 的服务器上，一条命令就能替你完成下面的步骤：它会安装缺少的 Docker、Git 和 Node.js，把 release 分支克隆到 `oneuptime` 文件夹，询问大家将使用的地址，然后运行 `npm start`：

```bash
curl -fsSL https://oneuptime.com/install.sh | bash
```

它还会询问管理员账号的邮箱和密码以及你的邮件服务器，两者都可以按 Enter 跳过。OneUptime 启动后，它会运行 `npm run finish-setup`。该命令检查管理员账号、HTTPS、邮件（会向管理员发送一封测试邮件）、探测器和备份，并等待几分钟，让 Let's Encrypt 证书这类会自动到位的东西就绪。最后它给出一份汇总，说明每个尚未完成的项该怎么做。要再次检查，请在 `oneuptime` 文件夹中运行 `npm run finish-setup`。

要在不提问的情况下安装（例如通过 cloud-init），请用环境变量给出答案。安装脚本开头的注释列出了全部变量。下面的命令会配置 Let's Encrypt HTTPS、管理员账号和邮件，并关闭注册：

```bash
curl -fsSL https://oneuptime.com/install.sh | \
  ONEUPTIME_HOST=oneuptime.example.com \
  ONEUPTIME_HTTPS_MODE=letsencrypt \
  ONEUPTIME_FIRST_ADMIN_EMAIL=admin@example.com \
  ONEUPTIME_FIRST_ADMIN_PASSWORD='a passphrase of 15 characters or more' \
  ONEUPTIME_SMTP_HOST=smtp.example.com \
  ONEUPTIME_SMTP_USERNAME=alerts@example.com \
  ONEUPTIME_SMTP_PASSWORD='your mail password' \
  ONEUPTIME_DISABLE_SIGNUP=true \
  bash
```

在使用 systemd 的服务器上，安装程序还会让 Docker 在每次开机时启动（`systemctl enable docker`），这样 OneUptime 在服务器重启后会重新运行。

在生产环境中请这样运行 OneUptime：安装程序会搭建下面的[完整仓库安装](#完整仓库安装)，由 `npm run update`、`npm run backup`、`npm run restore` 和 `npm run doctor` 维持它的运行。[独立快速开始](#独立快速开始无需克隆无需-nodejs)用于试用 OneUptime。

### 独立快速开始（无需克隆，无需 Node.js）

快速开始只用一个文件运行 OneUptime，用于试用：对于你要依赖的服务器，请使用上面的安装程序。快速开始没有完整安装的任何工具：

- `npm run update`：它会添加新设置、应用已更改的默认值，并在更新会跳过某个主版本之前停下。快速开始改为在[更新快速开始](#更新快速开始)中重新下载文件。
- `npm run backup` 和 `npm run restore`，以及 Admin Dashboard 的服务器设置中显示的有关其备份的信息：[备份快速开始](#备份快速开始)改为手动完成。
- `npm run doctor`，以及 `npm start` 在启动 OneUptime 前后所做的检查：快速开始有它自己的 doctor，见下文。
- 按服务器大小设定的内存上限：内存少于 16 GB 时，请按文件开头的说明，自己在 `.env` 中设置。
- low-RAM 和 scale 覆盖文件、自带的 ClamAV，以及 Valkey 的 append-only 文件（`VALKEY_APPEND_ONLY`）。
- 端口 4317 上基于 gRPC 的 OTLP，完整安装会打开它：快速开始只有在 `.env` 设置了 `ONEUPTIME_OTLP_GRPC_PORT` 时才会打开它，如文件开头所示。
- 你自己的证书颁发机构（`TRUSTED_CA_CERTIFICATES_FILE`）：快速开始不会挂载这样的文件。

如果你已经安装了带 Compose v2 插件的 Docker，并希望在不克隆仓库或不在主机上安装 Node.js 的情况下启动 OneUptime，可以下载独立的 `compose.quickstart.yml` 文件，并在它旁边放上探测器的 seccomp 配置文件，然后在该文件夹中启动：

```bash
curl -fsSLO https://oneuptime.com/compose.quickstart.yml -O https://oneuptime.com/compose.quickstart.seccomp.json
docker compose -f compose.quickstart.yml up -d
```

首次启动时，`init-secrets` 会在持久化 Docker 卷中生成随机 256 位密钥，重启后会自动复用；ClickHouse 配置也已直接内置在 Compose 文件中。探测器会像完整安装中一样，在受限环境中运行你的合成监视器的浏览器，所用的 seccomp 配置文件是 `compose.quickstart.seccomp.json`：请把它放在同一个文件夹中，否则启动会在做出任何更改之前停止。

如需自定义 `HOST`、HTTPS、端口、邮件或你自己的密钥，只需在 `compose.quickstart.yml` 同级目录放置标准 `.env` 文件，然后再次运行 `docker compose -f compose.quickstart.yml up -d`。[`config.example.env`](https://github.com/OneUptime/oneuptime/blob/release/config.example.env) 中为应用、ingress、探测器和 Runner 提供的每项设置都可以在这里使用，默认值与完整安装中相同。值中含有 `$` 或 `#` 时，请用单引号括起来，例如 `GLOBAL_EMAIL_SMTP_PASSWORD='p@ss$word #1'`：否则 Compose 会把 `$` 当作变量的开头，把 `#` 当作注释的开头。

然后，用应用启动后写入其日志的注册链接创建管理员账号：只有这个包含服务器设置令牌的链接才能创建第一个账号。下面的命令可以找到它：

```bash
docker compose -f compose.quickstart.yml logs app | grep "Create the admin account at"
```

当某些功能不正常时，请在 `compose.quickstart.yml` 所在的文件夹中运行快速开始的 doctor。它使用 OneUptime 自己的镜像，在快速开始的网络上运行，因此既不需要仓库，也不需要 Node.js：

```bash
docker compose -f compose.quickstart.yml run --rm doctor
```

It checks that PostgreSQL, Valkey and ClickHouse answer and that the app is ready, asks OneUptime what it sees of itself, as `npm run doctor` does, and lists what is wrong, worst first, each with its fix, then what is worth knowing but no fault, marked •, such as which products are switched off. It exits with `1` when something marked ✗ needs fixing, and takes `--json` and `--quiet` as `npm run doctor` does. It does not see the containers themselves, and says to run `docker compose -f compose.quickstart.yml ps` for them, unless you hand it the Docker socket, read-only, for that run:

```bash
docker compose -f compose.quickstart.yml run --rm -u root -v /var/run/docker.sock:/var/run/docker.sock:ro doctor
```

### 完整仓库安装

:::steps
### 克隆 release 分支

`release` 分支包含最新版本的文件。

```bash
git clone --depth 1 --single-branch --branch release https://github.com/OneUptime/oneuptime.git
cd oneuptime
```

### 创建 config.env

OneUptime 的所有设置都在 `config.env` 中。从示例文件开始：

```bash
cp config.example.env config.env
```

`config.env` 将保存你的安装的每个密码和密钥。`npm start` 会在写入它们之前，把该文件设为只有你能读写（模式 `600`），并在服务器的其他用户能够读取 `config.env` 时发出警告。请参阅 [Keep secrets in your secret store](/docs/self-hosted/hardening#keep-secrets-in-your-secret-store)。

`config.example.env` 列出了大多数安装会更改的设置。OneUptime 服务器读取的其他每项设置在 `config.env` 中同样有效，例如用于登录速率限制的 `IDENTITY_LOGIN_RATE_LIMIT_PER_IP_PER_WINDOW=50`：`npm start` 会把它传给 OneUptime，你没有设置的项保持其默认值。

[设置参考](/docs/self-hosted/settings-reference)列出了每项设置，以及它的默认值和设置它的 Helm chart 值。

当 `config.env` 中有 OneUptime 的任何部分都不读取的名称时，`npm start` 会发出警告，并指出你可能想用的设置：

```text
  ! PORT in config.env is not a setting OneUptime reads, so it does nothing. Did you mean ONEUPTIME_HTTP_PORT?
```

这只是一个警告：OneUptime 照常启动。`npm run doctor` 也会给出同样的提示，并附上修复方法。Docker Compose 启动的探测器和 Runner 使用它们自己的 `GLOBAL_PROBE_1_...`、`GLOBAL_PROBE_2_...` 和 `GLOBAL_RUNNER_...` 设置；要给其中某一个提供其他设置，请把它添加到 `docker-compose.override.yml` 中该服务的 `environment` 里。

### 设置主机名

打开 `config.env`，把 `HOST` 设为人们访问 OneUptime 时使用的域名或 IP 地址，不要带 `http://`。只有在自己的电脑上试用 OneUptime 时才保留 `localhost`。 IPv6 地址要像网址里那样写在方括号中，如有端口，写在方括号之后：`HOST=[2001:db8::1]:8080`。

```ini title="config.env"
HOST=oneuptime.example.com
```

### 启动 OneUptime

:::tabs
@tab npm
```bash
npm start
```
@tab Docker CLI
```bash
sh Scripts/Install/WithConfig.sh docker compose up --remove-orphans -d
```
首次启动前，请按 [生成随机密钥](#生成随机密钥) 中的说明自己替换占位密钥：只有 `npm start` 会替你完成这一步。
:::

`npm start` 会先检查服务器：Docker、内存、磁盘空间、OneUptime 使用的端口以及 `HOST`。遇到任何会让 OneUptime 无法工作的问题，它都会停下来并说明要改什么。然后它为 `config.env` 中的每个占位密钥生成各自的随机值，启动 OneUptime，并等待每个部分都有响应。首次启动需要几分钟，因为 Docker 要下载镜像，OneUptime 要创建数据库。最后它输出 **OneUptime is up!** 和要打开的地址。

### 创建第一个账号

打开 `npm start` 在 **OneUptime is up!** 之后打印的注册链接，例如 `http://localhost/accounts/register?setup=...`，然后注册。新实例上的第一个账号会成为它的主管理员，可以在 `/admin` 打开 Admin Dashboard。只有包含服务器设置令牌（`config.env` 中的 `ONEUPTIME_SETUP_TOKEN`）的链接才能创建这个账号：不带令牌的注册会被拒绝，因此第一个发现你的服务器的人无法让自己成为它的管理员。`npm run status-check` 会再次打印该链接。服务器有了账号之后，就不再使用该令牌。

要在不使用浏览器的情况下创建账号，请在首次启动前在 `config.env` 中设置 `ONEUPTIME_FIRST_ADMIN_EMAIL` 和 `ONEUPTIME_FIRST_ADMIN_PASSWORD`（15 到 100 个字符）：OneUptime 会在启动时创建该账号，之后你可以从 `config.env` 中删除密码。`https://oneuptime.com/install.sh` 上的安装程序会询问这两项。

在你之后，任何能访问该页面的人都可以注册。要阻止这一点，请打开 Admin Dashboard，前往 **设置 > 认证**，然后关闭 **允许注册**。你邀请加入项目的人仍然可以创建账号。要从首次启动起就关闭注册，请在首次启动前在 `config.env` 中设置 `DISABLE_SIGNUP=true`：OneUptime 只在服务器还是新的时候读取它一次，此后由该开关决定。

然后在 `/admin/setup` 完成服务器设置，在那里设置并测试邮件、短信和电话：参见[完成服务器设置](/docs/installation/self-hosting-guide#完成服务器设置)。
:::

### 生成随机密钥

`config.example.env` 中的每个密钥都是占位值，而这些占位值在 GitHub 上是公开的。`npm start` 会在启动任何内容之前为每一个生成各自的随机值，并列出它填写的设置：

| 设置 | 保护的内容 |
| --- | --- |
| `ONEUPTIME_SECRET` | OneUptime 自身服务之间的调用。 |
| `ENCRYPTION_SECRET` | OneUptime 存储的密钥（如集成令牌和 SMTP 密码），以及它签发的登录令牌。 |
| `DATABASE_PASSWORD`、`CLICKHOUSE_PASSWORD`、`VALKEY_PASSWORD` | 三个数据存储。 |
| `REGISTER_PROBE_KEY` | 向你的实例注册探测器。 |
| `GLOBAL_PROBE_1_KEY`、`GLOBAL_PROBE_2_KEY` | Docker Compose 可以运行的全局探测器（默认运行 `probe-1`）。 |
| `GLOBAL_RUNNER_KEY` | 内置的全局 Runner，运行所有项目的 JavaScript 步骤和 AI 代码修复。 |
| `ONEUPTIME_SETUP_TOKEN` | 创建新服务器的第一个账号，即它的管理员：只有包含它的注册链接才能创建。服务器有了账号之后就不再使用。 |

> [!IMPORTANT]
> OneUptime 启动后，请保留这些密钥。PostgreSQL 只在创建数据库时采用它的密码；之后单独更改 `ENCRYPTION_SECRET` 会使所有用旧密钥加密的值都无法读取：请改用 `npm run rotate-encryption-secret` 轮换它，它会用新密钥重新加密每个已存储的值。正因如此，`npm start` 只在新安装上、在 PostgreSQL 创建数据库之前设置 `DATABASE_PASSWORD` 和 `ENCRYPTION_SECRET`。

如果使用 Docker CLI，请在首次启动前把 `config.env` 设为只有你能访问，并自己替换占位值：

```bash
chmod 600 config.env
while grep -q "please-change-this-to-random-value" config.env; do
  sed -i "0,/please-change-this-to-random-value/{s/please-change-this-to-random-value/$(openssl rand -hex 32)/}" config.env
done
grep -c "please-change-this" config.env
```

最后一条命令输出 `0`：说明没有剩下任何占位值。这个循环使用 GNU `sed`，每台 Linux 服务器都有，而且它会保留文件的权限模式。

## 设置 HTTPS

OneUptime serves plain HTTP until you choose one of three ways to add HTTPS:

| | Let OneUptime get a certificate | Use your own certificate | Use your own reverse proxy |
| --- | --- | --- | --- |
| **TLS ends at** | OneUptime's `ingress`, with a free Let's Encrypt certificate it renews itself | OneUptime's `ingress`, with a certificate you give it: from your own certificate authority, a wildcard, or one you bought | Your proxy: Caddy, Nginx or a load balancer |
| **You need** | A public domain name pointing at the server, and ports 80 and 443 reachable from the internet | A certificate for your domain and its private key | A proxy, and a certificate for your domain |
| **Settings** | `PROVISION_SSL=true`, `HTTP_PROTOCOL=https` | `SSL_CERTIFICATE_FILE`, `SSL_CERTIFICATE_KEY_FILE`, `HTTP_PROTOCOL=https` | `PROVISION_SSL=false`, `HTTP_PROTOCOL=https`, `TRUSTED_PROXY_HOPS=2` |
| **Status pages on custom domains** | Work with no extra setup | Free certificates with `CUSTOM_DOMAIN_CERTIFICATES=letsencrypt`, or one you upload for each domain | Your proxy has to serve those domains too: see [Custom domains behind your own proxy](#custom-domains-behind-your-own-proxy) |

如果你把状态页面或仪表板放在自定义域名上，让 OneUptime 处理 TLS 是更简单的方案：ingress 会自己申请并提供这些域名的证书。

设置 `HTTP_PROTOCOL=https` 后，OneUptime 会生成 HTTPS 链接，把登录 Cookie 留在 HTTPS 上，并告诉浏览器只通过 HTTPS 访问你的 `HOST`。浏览器会在一年内、在这个名称的所有端口上遵守这一点；所以如果 `HOST` 将来需要重新通过普通 HTTP 应答，请提前一段时间把 `HSTS_MAX_AGE_SECONDS=0` 写进 `config.env`：浏览器会在下次访问时忘掉这条规则。

### 让 OneUptime 获取证书

:::steps
#### 将域名指向服务器

为你的域名创建一条 DNS `A` 记录（IPv6 用 `AAAA`），值为服务器的公网 IP 地址。如果添加了 `AAAA` 记录，还要为 OneUptime 开启 IPv6：参见[访问者地址](#访问者地址)。

#### 开启证书申请

在 `config.env` 中设置以下值：

```ini title="config.env"
HOST=oneuptime.example.com
PROVISION_SSL=true
HTTP_PROTOCOL=https
LETS_ENCRYPT_NOTIFICATION_EMAIL=ops@yourdomain.com
```

`HOST` 必须是域名：OneUptime 无法为 IP 地址或 `localhost` 获取证书。 留空时 `npm start` 会自动生成 `LETS_ENCRYPT_ACCOUNT_KEY`，`LETS_ENCRYPT_NOTIFICATION_EMAIL` 用于接收 Let's Encrypt 续期通知。

#### 使用新设置重新启动

```bash
npm start
```

#### 通过 HTTPS 打开你的实例

打开 `https://oneuptime.example.com`。OneUptime 在启动时申请证书，之后每小时检查一次，并在剩余有效期少于 30 天时续期。在第一张证书到来之前（通常在几分钟内），ingress 会提供一张临时的自签名证书，浏览器会发出警告。
:::

### Order certificates from another ACME server, or over DNS

OneUptime orders `HOST`'s certificate and the custom domains' from Let's Encrypt, which checks each name by connecting to it on port 80 from the internet. Settings in `config.env` change that:

- **Another ACME server.** `ACME_DIRECTORY_URL` orders them from a certificate authority of your own that speaks ACME, such as step-ca, HashiCorp Vault or Active Directory Certificate Services, which a server without internet access can reach; or from a public one that asks for an external account binding, such as ZeroSSL or Sectigo.
- **`HOST`'s name over DNS (DNS-01).** `ACME_DNS_PROVIDER` proves `HOST`'s name with the TXT record `_acme-challenge.<HOST>`, which OneUptime adds through your DNS provider's API before the check and removes after it, so port 80 can stay closed to the internet. It works with Cloudflare and Amazon Route 53. Custom domains are their owners' names, in zones OneUptime cannot write to: they are still checked on port 80.

Set them besides the settings of [Let OneUptime get a certificate](#让-oneuptime-获取证书), and restart with `npm start`. A `config.env` from before these settings does not have their lines: `npm run update` adds them.

#### Your own ACME server

With step-ca, for example, on a network the internet does not reach:

```ini title="config.env"
HOST=oneuptime.example.internal
PROVISION_SSL=true
HTTP_PROTOCOL=https
ACME_DIRECTORY_URL=https://ca.example.internal/acme/acme/directory
TRUSTED_CA_CERTIFICATES_FILE=./certs/ca-certificates.pem
```

OneUptime connects to the ACME server over HTTPS, so it has to trust the server's certificate: put your certificate authority's root in the file `TRUSTED_CA_CERTIFICATES_FILE` names (see [Trust your own certificate authority](#信任你自己的证书颁发机构)). Without it, the order fails and says so. The ACME server then checks `HOST`'s name on port 80 of the server, or over DNS with `ACME_DNS_PROVIDER`. Browsers trust the certificate when the devices they run on trust your certificate authority, and `npm run doctor` checks it against that file too.

For an ACME server that asks for an external account binding, set the key ID and the HMAC key it shows you, here ZeroSSL's:

```ini title="config.env"
ACME_DIRECTORY_URL=https://acme.zerossl.com/v2/DV90
ACME_EAB_KID=your-eab-key-id
ACME_EAB_HMAC_KEY=your-eab-hmac-key
```

OneUptime spaces its orders to stay within Let's Encrypt's rate limits only when it orders from Let's Encrypt. A certificate that lives less than 90 days, as step-ca's do (24 hours unless you change it), is renewed, and warned about by **OneUptime Health** and `npm run doctor`, in the same share of its life as a 90-day one: `HOST`'s is renewed in its last third, 8 hours before a 24-hour certificate expires.

#### Prove HOST's name over DNS

With Cloudflare, create an API token in **My Profile > API Tokens** with the **Zone > Zone > Read** and **Zone > DNS > Edit** permissions for the zone that holds `HOST`:

```ini title="config.env"
ACME_DNS_PROVIDER=cloudflare
ACME_DNS_CLOUDFLARE_API_TOKEN=your-api-token
```

With Amazon Route 53, give the access key of an IAM user:

```ini title="config.env"
ACME_DNS_PROVIDER=route53
ACME_DNS_ROUTE53_ACCESS_KEY_ID=your-access-key-id
ACME_DNS_ROUTE53_SECRET_ACCESS_KEY=your-secret-access-key
# Optional: found by HOST's name when empty.
ACME_DNS_ROUTE53_HOSTED_ZONE_ID=Z0123456789ABCDEFGHIJ
```

On an EC2 instance, leave the access key empty to use the role of the instance's profile instead, and set the instance's metadata hop limit to 2, so that containers reach it. The IAM user or role needs these permissions:

```json
{
  "Version": "2012-10-17",
  "Statement": [
    {
      "Effect": "Allow",
      "Action": "route53:ChangeResourceRecordSets",
      "Resource": "arn:aws:route53:::hostedzone/Z0123456789ABCDEFGHIJ"
    },
    {
      "Effect": "Allow",
      "Action": ["route53:GetChange", "route53:ListHostedZonesByName"],
      "Resource": "*"
    }
  ]
}
```

OneUptime waits until Route 53 serves the record on all of its name servers before the ACME server checks it. When an order fails, **OneUptime Health** in the Admin Dashboard says why, as the DNS provider answered: a token or key it does not take, a missing permission, or no zone that holds `HOST`. A record OneUptime cannot remove after an order does no harm: the log names it, and you can remove it by hand.

### Use your own certificate

OneUptime's ingress serves `HOST` over HTTPS with a certificate you already have: one your own certificate authority issued, a wildcard certificate, or one you bought. No proxy goes in front, and nothing is ordered from Let's Encrypt.

:::steps
#### Put the certificate in the certs folder

Copy the certificate, followed by its chain, and its private key into the `certs` folder of the OneUptime folder, and keep the key to its owner:

```bash
cp /path/to/fullchain.pem certs/oneuptime.crt
cp /path/to/privkey.pem certs/oneuptime.key
chmod 600 certs/oneuptime.key
```

Both files are in PEM form. The certificate file starts with `-----BEGIN CERTIFICATE-----`: your domain's certificate first, then the certificates of the authorities that issued it, as `fullchain.pem` holds them. The key file starts with `-----BEGIN PRIVATE KEY-----`, or a line like it, and has no passphrase, which the ingress cannot type: `openssl pkey -in key.pem -out key-without-passphrase.pem` writes it without one. A `.pfx` or `.p12` file gives both with `openssl pkcs12 -in cert.pfx -nokeys -out oneuptime.crt` and `openssl pkcs12 -in cert.pfx -nocerts -nodes -out oneuptime.key`. Git leaves your files in the `certs` folder alone.

#### Name the files in config.env

```ini title="config.env"
HOST=oneuptime.example.com
HTTP_PROTOCOL=https
PROVISION_SSL=false
SSL_CERTIFICATE_FILE=./certs/oneuptime.crt
SSL_CERTIFICATE_KEY_FILE=./certs/oneuptime.key
```

The certificate has to cover `HOST`: its name, or a wildcard such as `*.example.com`. Both paths start with `./certs/`: Docker Compose mounts that folder, read-only, in the ingress, and no other folder of this server. A `config.env` from before these settings does not have the lines: `npm run update` adds them.

#### Restart with the new settings

```bash
npm start
```

`npm start` checks the files first, as the ingress does. It stops when a file is missing, when the key is not the certificate's, when the certificate does not cover `HOST`, has expired or comes after its chain, and when `PROVISION_SSL=true` would order another certificate for `HOST` besides. It says what to change, and which certificate `HOST` is served with when nothing is wrong. `npm run doctor` says the same.

#### Open your instance over HTTPS

Open `https://oneuptime.example.com`. Your browser shows your certificate.
:::

To renew the certificate, copy the new files over the old ones, under the same names. The ingress reads them again every minute and serves the new certificate within a minute or two, with no restart. It serves only a pair that passes its checks: a renewed certificate with the old key, for example, is not served. The ingress then keeps the certificate it has and says why in its log, `docker compose logs ingress`.

**OneUptime Health** in the Admin Dashboard warns 14 days before the certificate `HOST` is served with expires, and emails the server admins. It also says when the ingress serves its temporary certificate instead, which happens when it has never been able to serve yours, and where to look.

The [standalone quickstart](#独立快速开始无需克隆无需-nodejs) mounts no `certs` folder: to use your own certificate, run OneUptime with the installer.

### 使用你自己的反向代理

以下步骤在与 OneUptime 相同的服务器上运行代理。如果你的代理运行在另一台机器上，请跳过第一步，把代理指向这台服务器的端口 80，并用云服务商的防火墙只让代理访问端口 80 和 443：绕过代理访问 OneUptime 的访问者，可以自己选择 OneUptime 用来计算他的地址。

:::steps
#### 将 ingress 移出端口 80 和 443

代理需要端口 80 和 443，所以要把 ingress 移到其他端口，并且只发布在这台服务器的回环地址 `127.0.0.1` 上，让访问者只能通过你的代理访问 OneUptime：

```ini title="config.env"
ONEUPTIME_HTTP_PORT=127.0.0.1:8080
STATUS_PAGE_HTTPS_PORT=127.0.0.1:8443
ONEUPTIME_OTLP_GRPC_PORT=127.0.0.1:4317
```

最后一行把基于 gRPC 的 OTLP 也只发布在回环地址上。[经由你自己的代理](#经由你自己的代理)介绍如何由你的代理转发它。

探测器使用主机网络，通过 `http://localhost` 访问 OneUptime。`npm start` 会把它改到 ingress 的新端口 `http://localhost:8080`，并加以说明。

#### 告诉 OneUptime 它位于代理之后

```ini title="config.env"
HOST=oneuptime.example.com
HTTP_PROTOCOL=https
PROVISION_SSL=false
TRUSTED_PROXY_HOPS=2
```

`HTTP_PROTOCOL=https` 让 OneUptime 生成的链接使用 HTTPS。`TRUSTED_PROXY_HOPS=2` 把你的代理和 OneUptime 的 ingress 都计算在内，这样 OneUptime 会在 IP 允许列表和速率限制中读取访问者的真实地址。每多一层会追加 `X-Forwarded-For` 的代理（例如 CDN 或负载均衡器），就再加一。

#### 在新端口上重新启动 OneUptime

```bash
npm start
```

`npm start` 会在 ingress 现在监听的地址 `127.0.0.1:8080` 上检查 OneUptime，最后输出 **OneUptime is up!**

现在只有这台服务器能访问 ingress。ingress 按主机名路由请求：只有 `HOST` 和 `localhost` 能访问整个应用，其他任何名称（包括地址 `127.0.0.1`）都会被当作状态页面的域名。所以你的代理会把浏览器请求的名称 `HOST` 原样传过去，探测器调用 `http://localhost:8080`，而 `npm start` 结尾的检查和 `npm run doctor` 一样，会用主机名 `localhost:8080` 连接到 `127.0.0.1:8080`。

#### 配置代理

:::tabs
@tab Caddy
```text title="Caddyfile"
oneuptime.example.com {
	reverse_proxy localhost:8080
}
```
Caddy 会自己获取并续期证书，把 HTTP 重定向到 HTTPS，并放行 WebSocket 连接。修改文件后请重新加载 Caddy，例如使用 `sudo systemctl reload caddy`。

`config.env` keeps the settings of the steps above: `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` and `TRUSTED_PROXY_HOPS=2`, which counts Caddy and the ingress. `npm run doctor -- --all` then says `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
@tab Nginx
```nginx title="/etc/nginx/conf.d/oneuptime.conf"
map $http_upgrade $oneuptime_connection_upgrade {
    default upgrade;
    ""      close;
}

server {
    listen 80;
    server_name oneuptime.example.com;
    return 301 https://$host$request_uri;
}

server {
    listen 443 ssl;
    server_name oneuptime.example.com;

    ssl_certificate     /etc/letsencrypt/live/oneuptime.example.com/fullchain.pem;
    ssl_certificate_key /etc/letsencrypt/live/oneuptime.example.com/privkey.pem;

    # The limits OneUptime's own ingress uses.
    client_max_body_size 50M;
    proxy_read_timeout 300s;
    proxy_send_timeout 300s;

    proxy_http_version 1.1;
    proxy_set_header Host $host;
    proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
    proxy_set_header X-Forwarded-Proto $scheme;
    proxy_set_header Upgrade $http_upgrade;
    proxy_set_header Connection $oneuptime_connection_upgrade;

    location / {
        proxy_pass http://127.0.0.1:8080;
    }

    # MCP clients keep a stream open.
    location /mcp {
        proxy_pass http://127.0.0.1:8080;
        proxy_buffering off;
        proxy_read_timeout 120s;
        proxy_send_timeout 120s;
    }
}
```
证书路径是 Certbot 存放 Let's Encrypt 证书的位置；如果你的证书来自其他地方，请使用它自己的路径。使用 `sudo nginx -t && sudo systemctl reload nginx` 检查文件并重新加载 Nginx。

`config.env` keeps the settings of the steps above: `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` and `TRUSTED_PROXY_HOPS=2`, which counts Nginx and the ingress. `npm run doctor -- --all` then says `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
@tab Traefik
Run Traefik on this server as a service, or in a container with `network_mode: host`, so it reaches `127.0.0.1:8080`. Its static configuration names the entry points, a certificate resolver and a longer read timeout, and a file of dynamic configuration sends `HOST` to OneUptime:

```yaml title="/etc/traefik/traefik.yml"
entryPoints:
  web:
    address: ":80"
    http:
      redirections:
        entryPoint:
          to: websecure
          scheme: https
  websecure:
    address: ":443"
    transport:
      respondingTimeouts:
        readTimeout: 300s

certificatesResolvers:
  letsencrypt:
    acme:
      email: ops@example.com
      storage: /etc/traefik/acme.json
      httpChallenge:
        entryPoint: web

providers:
  file:
    directory: /etc/traefik/dynamic
```

```yaml title="/etc/traefik/dynamic/oneuptime.yml"
http:
  routers:
    oneuptime:
      rule: Host(`oneuptime.example.com`)
      entryPoints:
        - websecure
      service: oneuptime
      tls:
        certResolver: letsencrypt
  services:
    oneuptime:
      loadBalancer:
        servers:
          - url: http://127.0.0.1:8080
```
Traefik gets and renews the certificate itself, passes on the host name, sets `X-Forwarded-Proto` and `X-Forwarded-For` in place of any a visitor sends, and passes WebSocket connections and MCP streams through. From Traefik 3 on, it ends a request it has not read within 60 seconds, such as a long upload: `readTimeout` gives it the 300 seconds of OneUptime's own ingress. It limits no request body, and OneUptime's ingress refuses one over 50 MB. Restart Traefik after you change its static configuration; it reads the dynamic file again by itself.

With Cloudflare's proxy in front of Traefik too, list Cloudflare's addresses under the entry point's `forwardedHeaders.trustedIPs`, so that Traefik keeps the visitor's address Cloudflare sends, and set `TRUSTED_PROXY_HOPS=3`: Cloudflare, Traefik and the ingress.

`config.env` keeps the settings of the steps above: `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` and `TRUSTED_PROXY_HOPS=2`, which counts Traefik and the ingress. `npm run doctor -- --all` then says `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
@tab HAProxy
HAProxy reads the certificate, followed by its chain, and its key from one file: `cat fullchain.pem privkey.pem > /etc/haproxy/certs/oneuptime.example.com.pem`. Keep the `global` section of `/etc/haproxy/haproxy.cfg`, and put these sections after it, in place of the rest:

```text title="/etc/haproxy/haproxy.cfg"
defaults
    mode http
    option forwardfor
    timeout connect 5s
    timeout client  300s
    timeout server  300s
    # WebSocket connections stay open this long while quiet.
    timeout tunnel  1h

frontend oneuptime_http
    bind :80
    http-request redirect scheme https code 301

frontend oneuptime_https
    bind :443 ssl crt /etc/haproxy/certs/oneuptime.example.com.pem
    http-request set-header X-Forwarded-Proto https
    default_backend oneuptime

backend oneuptime
    server ingress 127.0.0.1:8080
```
HAProxy passes on the host name as the browser sent it, `option forwardfor` adds the visitor's address to `X-Forwarded-For`, and `timeout tunnel` keeps WebSocket connections open while they are quiet. It limits no request body, and OneUptime's ingress refuses one over 50 MB. Check the file and reload HAProxy with `haproxy -c -f /etc/haproxy/haproxy.cfg && sudo systemctl reload haproxy`.

`config.env` keeps the settings of the steps above: `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` and `TRUSTED_PROXY_HOPS=2`, which counts HAProxy and the ingress. `npm run doctor -- --all` then says `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
@tab Apache
On Debian and Ubuntu, turn on the modules the site needs:

```bash
sudo a2enmod ssl proxy proxy_http proxy_wstunnel headers rewrite
```

```apache title="/etc/apache2/sites-available/oneuptime.conf"
<VirtualHost *:80>
    ServerName oneuptime.example.com
    Redirect permanent / https://oneuptime.example.com/
</VirtualHost>

<VirtualHost *:443>
    ServerName oneuptime.example.com

    SSLEngine on
    SSLCertificateFile    /etc/letsencrypt/live/oneuptime.example.com/fullchain.pem
    SSLCertificateKeyFile /etc/letsencrypt/live/oneuptime.example.com/privkey.pem

    # The host name the browser sent, the scheme, and the limits OneUptime's own ingress uses.
    ProxyPreserveHost On
    RequestHeader set X-Forwarded-Proto "https"
    ProxyTimeout 300
    LimitRequestBody 52428800

    # WebSocket connections.
    RewriteEngine On
    RewriteCond %{HTTP:Upgrade} =websocket [NC]
    RewriteRule ^/(.*)$ ws://127.0.0.1:8080/$1 [P,L]

    # MCP clients keep a stream open.
    ProxyPass        /mcp http://127.0.0.1:8080/mcp flushpackets=on
    ProxyPassReverse /mcp http://127.0.0.1:8080/mcp

    ProxyPass        / http://127.0.0.1:8080/
    ProxyPassReverse / http://127.0.0.1:8080/
</VirtualHost>
```
Apache adds the visitor's address to `X-Forwarded-For` itself. The certificate paths are where Certbot puts a Let's Encrypt certificate; use your own certificate's paths if it comes from elsewhere. Turn the site on and reload Apache with `sudo a2ensite oneuptime && sudo apachectl configtest && sudo systemctl reload apache2`.

`config.env` keeps the settings of the steps above: `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` and `TRUSTED_PROXY_HOPS=2`, which counts Apache and the ingress. `npm run doctor -- --all` then says `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
@tab Cloudflare Tunnel
Cloudflare ends TLS at its edge, and `cloudflared` on this server brings each request to the ingress, so no port of this server has to be open to the internet. Create the tunnel with `cloudflared tunnel create oneuptime`, which writes its credentials file, and point `HOST` at it with `cloudflared tunnel route dns oneuptime oneuptime.example.com`. Then move the credentials file to `/etc/cloudflared`, and send `HOST` to the ingress:

```yaml title="/etc/cloudflared/config.yml"
tunnel: <tunnel ID>
credentials-file: /etc/cloudflared/<tunnel ID>.json

ingress:
  - hostname: oneuptime.example.com
    service: http://localhost:8080
  - service: http_status:404
```
Run `cloudflared` on this server as a service, or in a container with `network_mode: host`, so it reaches `localhost:8080`, and restart it after you change the file. In a tunnel you manage from Cloudflare's dashboard instead, route `HOST` to the service `http://localhost:8080` there.

Cloudflare passes on the host name, sends `X-Forwarded-Proto`, adds the visitor's address to `X-Forwarded-For`, and passes WebSocket connections through. It ends a request with error 524 when OneUptime takes more than 100 seconds to answer it, where OneUptime's own ingress waits 300 seconds. It takes request bodies of up to 100 MB on its Free and Pro plans, more than the 50 MB OneUptime's ingress takes.

Cloudflare passes on only the names it serves: status pages, dashboards and forms on their own domains reach the tunnel only as zones of your Cloudflare account, each routed to the tunnel with a rule of its own above the last one, or as custom hostnames of Cloudflare for SaaS.

`config.env` keeps the settings of the steps above: `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` and `TRUSTED_PROXY_HOPS=2`, which counts Cloudflare and the ingress, as `cloudflared` adds no address to `X-Forwarded-For`. `npm run doctor -- --all` then says `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
@tab AWS ALB
An Application Load Balancer ends TLS with a certificate from AWS Certificate Manager, and forwards each request to port 80 of this server. As with any proxy on another machine, skip the first step above: the ingress stays on ports 80 and 443, and only the load balancer's security group may reach them. Set up the load balancer with:

- A target group with the protocol `HTTP` and the port `80`, this server as its target, and health checks on the path `/status/live`, which OneUptime answers whatever the host name.
- A listener for `HTTPS` on port 443, with your certificate, that forwards to the target group, and one for `HTTP` on port 80 that redirects to HTTPS.
- An idle timeout of 300 seconds in the load balancer's attributes, in place of 60, as long as OneUptime's own ingress waits for its slowest answers.

The load balancer passes on the host name, sends `X-Forwarded-Proto`, adds the visitor's address to `X-Forwarded-For`, and passes WebSocket connections through. It limits no request body, and OneUptime's ingress refuses one over 50 MB.

`config.env` keeps the settings of the step that tells OneUptime it is behind a proxy: `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` and `TRUSTED_PROXY_HOPS=2`, which counts the load balancer and the ingress. `npm run doctor -- --all` then says `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
:::

Each of them sends `X-Forwarded-Proto`, which tells OneUptime that a visitor came over HTTPS. Any other proxy has to send it too, or the sign-in cookies of status pages and dashboards on your custom domains are not kept on HTTPS.

#### 通过代理打开你的实例

打开 `https://oneuptime.example.com`。你应该会看到 OneUptime 的登录页面，使用的是你的代理的证书。
:::

> [!NOTE]
> 基于 HTTP 的 OTLP（`/otlp`）会原样经由你的代理到达 OneUptime。对于基于 gRPC 的 OTLP，请让你的代理把它转发到端口 4317：请参阅[经由你自己的代理](#经由你自己的代理)。

### Custom domains behind your own proxy

Status pages, dashboards and forms on their own domains reach OneUptime through your proxy as well, so the proxy has to serve each of those domains over HTTPS. Two setups do that with no change to the proxy when someone adds a domain, and only for a domain whose CNAME record OneUptime has verified:

| | Caddy orders the certificates | HAProxy passes the domains on to OneUptime |
| --- | --- | --- |
| **Who orders a domain's certificate** | Caddy, the first time someone opens the domain | OneUptime, from Let's Encrypt, once the domain is verified |
| **HOST's certificate** | Caddy's | Your proxy's |
| **Settings** | Those of the steps above | `CUSTOM_DOMAIN_CERTIFICATES=letsencrypt`, `INGRESS_PROXY_PROTOCOL=true`, `TRUSTED_PROXY_HOPS=1` |

Nginx does neither: it orders no certificates, and while it ends TLS for `HOST` it cannot also pass other names on whole and still name each visitor to OneUptime. Behind Nginx, upload a certificate for each domain under its **More fields**, or put Caddy or HAProxy in front of OneUptime instead.

#### Let Caddy order the certificates

Before Caddy orders a certificate for a name it has none for, it asks OneUptime. `GET /status-page-api/custom-domain-allowed?domain=<name>` answers `200` for the domain of a status page, a dashboard or a form whose CNAME record OneUptime has verified, and `404` for any other name, so nobody can make Caddy order certificates for names of their own. Replace the Caddyfile of the steps above with:

```text title="Caddyfile"
{
	on_demand_tls {
		ask http://localhost:8080/status-page-api/custom-domain-allowed
	}
}

oneuptime.example.com {
	reverse_proxy localhost:8080
}

https:// {
	tls {
		on_demand
	}
	reverse_proxy localhost:8080
}
```

Reload Caddy, for example with `sudo systemctl reload caddy`. `config.env` keeps the settings of the steps above, `TRUSTED_PROXY_HOPS=2` included: Caddy replaces any `X-Forwarded-For` a visitor sends with the address it sees.

The first visit to a newly verified domain waits a few seconds while Caddy orders its certificate. A domain verified in the last minute may answer `404` until the minute is over, as OneUptime keeps each answer a minute. Caddy passes each name on as the browser sent it, so OneUptime serves that domain's status page, dashboard or form.

#### Pass the domains on to OneUptime with HAProxy

Here HAProxy ends TLS for `HOST` with its own certificate, and passes every other name on whole to OneUptime's ingress, which orders each domain's certificate from Let's Encrypt and serves it, as it does with no proxy in front. A connection passed on whole has no `X-Forwarded-For` for the proxy to add the visitor to, so HAProxy names each visitor with the PROXY protocol instead, on every connection it opens to the ingress, `HOST`'s included. The ingress then adds the only `X-Forwarded-For` entry OneUptime counts, so `TRUSTED_PROXY_HOPS` goes back to `1`.

The ingress sees HAProxy's connections come from the gateway of OneUptime's Docker network. Print its address:

```bash
docker network ls --quiet --filter name=_oneuptime | xargs docker network inspect --format '{{range .IPAM.Config}}{{.Gateway}} {{end}}'
```

Put it in `config.env`, in place of `172.18.0.1`, next to the settings of the steps above:

```ini title="config.env"
TRUSTED_PROXY_HOPS=1
CUSTOM_DOMAIN_CERTIFICATES=letsencrypt
INGRESS_PROXY_PROTOCOL=true
INGRESS_PROXY_PROTOCOL_TRUSTED_ADDRESSES=172.18.0.1
```

HAProxy reads `HOST`'s certificate, followed by its chain, and its key from one file: `cat fullchain.pem privkey.pem > /etc/haproxy/certs/oneuptime.example.com.pem`.

```text title="/etc/haproxy/haproxy.cfg"
defaults
    timeout connect 5s
    timeout client  300s
    timeout server  300s
    timeout tunnel  1h

# Port 80: HOST goes to HTTPS. Every other name goes on to OneUptime,
# which answers Let's Encrypt's checks of the custom domains there.
frontend oneuptime_http
    bind :80
    mode http
    http-request redirect scheme https code 301 if { hdr(host) -i oneuptime.example.com }
    default_backend oneuptime_ingress_http

# Port 443: TLS for HOST ends at HAProxy. Every other name passes on whole.
frontend oneuptime_https
    bind :443
    mode tcp
    tcp-request inspect-delay 5s
    tcp-request content accept if { req.ssl_hello_type 1 }
    use_backend oneuptime_host_tls if { req.ssl_sni -i oneuptime.example.com }
    default_backend oneuptime_ingress_tls

backend oneuptime_host_tls
    mode tcp
    server host 127.0.0.1:4443 send-proxy-v2

frontend oneuptime_host
    bind 127.0.0.1:4443 ssl crt /etc/haproxy/certs/oneuptime.example.com.pem accept-proxy
    mode http
    http-request set-header X-Forwarded-Proto https
    default_backend oneuptime_ingress_http

backend oneuptime_ingress_http
    mode http
    server ingress 127.0.0.1:8080 send-proxy-v2

backend oneuptime_ingress_tls
    mode tcp
    server ingress 127.0.0.1:8443 send-proxy-v2
```

Check the file and reload HAProxy with `haproxy -c -f /etc/haproxy/haproxy.cfg && sudo systemctl reload haproxy`, then run `npm start`. The ingress now takes only connections that open with the PROXY protocol on ports 8080 and 8443, and `npm start`, `npm run doctor` and the bundled probe reach it on `127.0.0.1:7848` instead (see [Behind a load balancer that sends the PROXY protocol](#位于发送-proxy-协议的负载均衡器之后)).

`npm run doctor -- --all` then says `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.` A custom domain is served with its own Let's Encrypt certificate within 15 minutes of being verified: its Status column says when.

## 通过 gRPC 发送 OTLP

ingress 在服务器的端口 4317（OpenTelemetry 的默认端口）上接收不带 TLS 的基于 gRPC 的 OTLP，该端口由 `config.env` 中的 `ONEUPTIME_OTLP_GRPC_PORT` 发布。把导出器指向 `oneuptime.example.com:4317` 并关闭 TLS，然后在 `x-oneuptime-token` 标头中发送你的摄取密钥。在 OpenTelemetry Collector 中：

```yaml title="otel-collector-config.yaml"
exporters:
  otlp:
    endpoint: oneuptime.example.com:4317
    tls:
      insecure: true
    headers:
      x-oneuptime-token: YOUR_ONEUPTIME_INGESTION_KEY
```

Without TLS, anyone on the network between the exporter and OneUptime can read the ingestion key and the telemetry, so use port 4317 on a network you trust. Over the internet, send gRPC over TLS: to port 443 when OneUptime serves its address over HTTPS itself, with a Let's Encrypt certificate (`PROVISION_SSL=true`) or [your own](#use-your-own-certificate) (`SSL_CERTIFICATE_FILE`), or through your own proxy.

### 经由你自己的代理

你的代理终止 TLS，并以不带 TLS 的 HTTP/2 把 gRPC 转发到端口 4317。如果代理在这台服务器上，请像[使用你自己的反向代理](#使用你自己的反向代理)中那样，只在回环地址上发布该端口：

```ini title="config.env"
ONEUPTIME_OTLP_GRPC_PORT=127.0.0.1:4317
```

然后让代理把 OTLP gRPC 服务转发到那里，与它已经转发给 OneUptime 的内容并列：

:::tabs
@tab Caddy
```text title="Caddyfile"
oneuptime.example.com {
	@otlpGrpc path /opentelemetry.proto.collector.*
	reverse_proxy @otlpGrpc h2c://localhost:4317
	reverse_proxy localhost:8080
}
```
@tab Nginx
```nginx title="/etc/nginx/conf.d/oneuptime.conf"
server {
    listen 443 ssl;
    http2 on;
    server_name oneuptime.example.com;

    location /opentelemetry.proto.collector. {
        grpc_pass grpc://127.0.0.1:4317;
        # The limit OneUptime's own ingress uses for gRPC.
        client_max_body_size 4M;
    }

    location / {
        proxy_pass http://127.0.0.1:8080;
    }
}
```
把 `location` 和 `http2 on;` 添加到你已有的 server 中，并保留它的证书和 `proxy_set_header` 行。1.25.1 之前的 Nginx 使用 `listen 443 ssl http2;` 而不是 `http2 on;`。
@tab Traefik
```yaml title="traefik-dynamic.yaml"
http:
  routers:
    oneuptime-otlp-grpc:
      rule: Host(`oneuptime.example.com`) && PathPrefix(`/opentelemetry.proto.collector.`)
      service: oneuptime-otlp-grpc
      tls: {}
  services:
    oneuptime-otlp-grpc:
      loadBalancer:
        servers:
          - url: h2c://127.0.0.1:4317
```
:::

之后，导出器通过 TLS 发送到 `oneuptime.example.com:443`，不带 `insecure: true`。如果代理在另一台机器上，请把它指向这台服务器的端口 4317，而不是 `127.0.0.1:4317`，并且只让代理访问该端口。

### 关闭该端口

在 `config.env` 中将该设置留空，然后运行 `npm start`：

```ini title="config.env"
ONEUPTIME_OTLP_GRPC_PORT=
```

基于 HTTP 的 OTLP 在 `ONEUPTIME_HTTP_PORT` 上继续可用。早于此设置的 `config.env` 中没有这一行，因此该端口会保持关闭，直到 `npm run update` 添加这一行。`NGINX_HTTP2=off` 也会关闭此端口上的 gRPC。

`npm run doctor` 会像导出器一样向该端口发送一个不带密钥的调用，并说明 OneUptime 是否响应。

## 访问者地址

OneUptime 按访问者连接时所用的地址来计算每个访问者：登录限制、其他按地址的限制，以及状态页和仪表板的 IP 允许列表，都读取这个地址。有三种部署需要一项设置，才能让这个地址是访问者自己的地址：

| 部署 | 设置 |
| --- | --- |
| 有人通过 IPv6 访问 OneUptime，例如通过 `AAAA` 记录 | 在 `docker-compose.override.yml` 中为 OneUptime 的网络开启 IPv6 |
| OneUptime 前面有你自己的反向代理 | `TRUSTED_PROXY_HOPS=2`，并且 ingress 发布在 `127.0.0.1` 上（参见[使用你自己的反向代理](#使用你自己的反向代理)） |
| OneUptime 前面有一个自己终止每个连接的负载均衡器：DigitalOcean 的、Hetzner 的、Linode NodeBalancer、AWS Classic Load Balancer、HAProxy | `INGRESS_PROXY_PROTOCOL=true`，并提供负载均衡器的地址（参见[位于发送 PROXY 协议的负载均衡器之后](#位于发送-proxy-协议的负载均衡器之后)） |

OneUptime 的网络没有开启 IPv6 时，Docker 会用它自己的一个地址把每个通过 IPv6 来的访问者转交给 OneUptime，OneUptime 就会把他们全部算作同一个访问者：一个人的登录失败可能会把其他人锁在外面。开启 IPv6 需要 Docker Engine 27 或更高版本（`docker version` 会显示你的版本）。

:::steps
### 开启 IPv6

创建 `docker-compose.override.yml`（放在 `docker-compose.yml` 旁边），或把以下内容加到你已有的文件中；`npm start` 和 `npm run update` 会读取它：

```yaml title="docker-compose.override.yml"
networks:
  oneuptime:
    enable_ipv6: true
```

### 重新启动 OneUptime

```bash
npm stop
npm start
```

OneUptime 会先停止，再在网络开启 IPv6 的情况下重新启动。你的数据会保留。如果你自己的容器（例如反向代理）仍连接在 OneUptime 的网络上，Docker 无法删除这个网络：请先把它从 OneUptime 的网络断开，之后再连接回来。如果 `npm start` 因 `has active endpoints` 而停止，请断开它，然后再次运行 `npm stop` 和 `npm start`。

### 检查网络

```bash
docker network ls --quiet --filter name=_oneuptime | xargs docker network inspect | grep EnableIPv6
```

它会输出 `"EnableIPv6": true,`。
:::

### 位于发送 PROXY 协议的负载均衡器之后

自己终止每个连接的负载均衡器会从它自己的地址把每个访问者转给 OneUptime，因此 OneUptime 会把他们全部算作一个访问者。大多数此类负载均衡器都能发送 PROXY 协议，它会在每个连接开始时说明访问者是谁：在 DigitalOcean 和 Hetzner 的负载均衡器设置中，它是一个名为 **Proxy Protocol** 的开关；在 Linode NodeBalancer 上，它是每个端口配置中的 **Proxy Protocol**。

请同时在负载均衡器上和 `config.env` 中开启它。开启后，ingress 在 `ONEUPTIME_HTTP_PORT`、`STATUS_PAGE_HTTPS_PORT` 和 `ONEUPTIME_OTLP_GRPC_PORT` 发布它的端口上只接受以 PROXY 协议开头的连接，并丢弃其他任何连接：

```ini title="config.env"
INGRESS_PROXY_PROTOCOL=true
INGRESS_PROXY_PROTOCOL_TRUSTED_ADDRESSES=10.0.0.0/8
```

`INGRESS_PROXY_PROTOCOL_TRUSTED_ADDRESSES` 是负载均衡器连接到这台服务器时所用的地址，用逗号分隔：它的私有网络的地址范围，或它自己的地址。OneUptime 只在来自这些地址的连接上从 PROXY 协议中获取访问者的地址，来自其他任何地方的连接保留它们自己的地址。然后运行 `npm start`；如果开关已开启但没有地址，它会停止。

请用云服务商的防火墙，只让负载均衡器访问这些端口：任何从你信任的地址访问它们的人，都可以把任意地址说成是自己的。

这台服务器自己的请求（来自自带的探测器、`npm start` 结束时的检查以及 `npm run doctor`）会发送到 `127.0.0.1:7848`，在开启 PROXY 协议时，ingress 在那里接收不带 PROXY 协议的请求；`npm start` 会把探测器指向那里，并给出提示。请保持 `TRUSTED_PROXY_HOPS` 不变：发送 PROXY 协议的负载均衡器不会添加 `X-Forwarded-For`。

[独立快速开始](#独立快速开始无需克隆无需-nodejs)在它的 `.env` 中接受这两项设置。它的探测器在快速开始自己的网络上通过名称访问 ingress，因此也要在同一个 `.env` 中用 `GLOBAL_PROBE_1_ONEUPTIME_URL=http://ingress:7848` 把它指向那里接收不带 PROXY 协议的请求的端口：否则它会显示“已断开”，并且不运行任何监视器。

要关闭它，请清空 `config.env` 中的 `INGRESS_PROXY_PROTOCOL`，在负载均衡器上关闭它，然后运行 `npm start`。

当多人从同一个私有网络地址登录时，Admin Dashboard 的 **OneUptime 健康状况** 页面会指出这一点，并给出可以改变它的设置。

## 位于出站代理之后

当这台服务器只能通过代理访问互联网时，OneUptime 有三个部分需要用到它。每个部分从各自的位置读取代理设置：

| 访问互联网的部分 | 设置其代理的位置 |
| --- | --- |
| OneUptime 的应用和全局 Runner，以及扩展覆盖配置的 worker、critical worker 和 telemetry writer：邮件和短信服务商、Slack、Microsoft Teams、Webhook、LLM 提供商和 Let's Encrypt | `config.env` 中的 `HTTPS_PROXY`、`HTTP_PROXY` 和 `NO_PROXY` |
| 探测器，用于访问它监控的站点 | `config.env` 中的 `GLOBAL_PROBE_1_HTTPS_PROXY_URL`、`GLOBAL_PROBE_1_HTTP_PROXY_URL` 和 `GLOBAL_PROBE_1_NO_PROXY` |
| Docker，用于拉取 OneUptime 的镜像 | Docker 守护进程自己的代理 |

在拉取任何内容之前，如果设置了代理但 Docker 守护进程没有代理，或者你的 shell 中有一个 `config.env` 没有指定的代理，`npm start` 会发出警告。

:::steps
### 在 config.env 中设置代理

```bash title="config.env"
HTTPS_PROXY=http://proxy.corp.example:3128
HTTP_PROXY=http://proxy.corp.example:3128
NO_PROXY=.corp.example,10.0.0.0/8
```

用户名和密码以百分号编码的形式放在 URL 中：密码 `p@ss` 写作 `http://user:p%40ss@proxy.corp.example:3128`。请用容器能够访问的地址指定代理。在容器内部，`127.0.0.1` 和 `localhost` 指的是容器本身，而不是这台服务器。

OneUptime 自己的服务始终直接访问。`NO_PROXY` 指定其他需要直接访问的主机，用逗号分隔：可以是名称、后缀（例如 `.corp.example`）或地址范围（例如 `10.0.0.0/8`）。早于这些行的 `config.env` 中没有它们：`npm run update` 会添加它们。

### 为 Docker 守护进程设置代理

在 Linux 上，为 Docker 的服务打开一个 drop-in 配置文件：

```bash
sudo systemctl edit docker
```

添加以下几行并保存：

```ini
[Service]
Environment="HTTPS_PROXY=http://proxy.corp.example:3128"
Environment="HTTP_PROXY=http://proxy.corp.example:3128"
Environment="NO_PROXY=localhost,127.0.0.1"
```

重新启动 Docker。在它重新启动期间，OneUptime 的容器会停止：

```bash
sudo systemctl restart docker
```

现在 `docker info` 会以 `HTTP Proxy` 和 `HTTPS Proxy` 显示该代理。在 Docker Desktop 上，请改为在 Docker Desktop 自己的设置中设置它：先进入 Resources，然后进入 Proxies。

### 使用代理启动 OneUptime

```bash
npm start
```

容器会使用该代理重新创建。`docker compose restart` 不会重新读取 `config.env`。
:::

要查看服务器使用的是什么，请在 Admin Dashboard 中打开支持包。它的 `outboundProxy` 用主机和端口指明代理，绝不包含用户名或密码，并列出无论 `NO_PROXY` 怎么设置都直接访问的主机。哪些连接使用代理，请参阅[私有网络访问](/docs/self-hosted/private-network-access#位于出站代理之后)。

## 信任你自己的证书颁发机构

OneUptime 信任公共证书颁发机构。如果某台服务器的证书由你自己的证书颁发机构签发，那么在 OneUptime 也信任该机构之前，它会被拒绝：例如 SMTP 中继、SSO 提供商、Webhook、你监控的站点，或检查 TLS 的代理。只需一项设置，就能让 OneUptime 的每个部分都信任它。

:::steps
### 把证书放到服务器上

把你的证书颁发机构的证书复制到 OneUptime 文件夹中的 `certs` 文件夹，并让服务器的每个用户都能读取它：

```bash
cp /path/to/corp-root-ca.pem certs/ca-certificates.pem
chmod 644 certs/ca-certificates.pem
```

该文件采用 PEM 格式：以 `-----BEGIN CERTIFICATE-----` 开头。要信任多个机构，请把它们的证书依次放在这个文件中。DER 格式的证书可以用 `openssl x509 -inform der -in ca.crt -out ca.pem` 转换。Git 不会改动你放在 `certs` 文件夹中的文件。

### 在 config.env 中指定该文件

```bash title="config.env"
TRUSTED_CA_CERTIFICATES_FILE=./certs/ca-certificates.pem
```

不以 `/` 开头的路径相对于 OneUptime 文件夹读取。早于此设置的 `config.env` 中没有这一行：`npm run update` 会添加它。

### 使用你的证书颁发机构启动 OneUptime

```bash
npm start
```

`npm start` 会先检查该文件。文件缺失或其中没有证书时，它会停止；否则它会说明 OneUptime 信任多少个证书颁发机构。
:::

Docker Compose mounts the file, read-only, in the app, the ingress, the probes and the global Runner, and in the worker, the critical worker and the telemetry writer of the scale overlay. Each of them trusts it besides the public certificate authorities: for email, single sign-on, webhooks, LLM providers, Let's Encrypt or [your own ACME server](#order-certificates-from-another-acme-server-or-over-dns), and every monitor. As they start, the probes also give it to the browsers of synthetic monitors. The [standalone quickstart](#独立快速开始无需克隆无需-nodejs) mounts no such file: to trust a certificate authority of your own, run OneUptime with the installer.

每个容器在启动时读取该文件。更改文件内容后，请重新启动 OneUptime：

```bash
npm stop
npm start
```

`config.env` 中的 `NODE_EXTRA_CA_CERTS` 和 `NODE_TLS_REJECT_UNAUTHORIZED` 不会传到任何容器，因此不起任何作用：`npm run doctor` 发现它们时会指出这一点。不要为了访问这样的服务器而关闭证书检查。否则网络上的任何人都能读取并篡改 OneUptime 发送的内容。

设置 `TWILIO_CA_BUNDLE` 后，它指定的是 OneUptime 发往 Twilio 的请求唯一信任的证书颁发机构：既不包括公共机构，也不包括你的机构。将它留空，这些请求就会同时信任两者。

Admin Dashboard 中的 **OneUptime 健康状况** 会在你的某个证书颁发机构到期前 30 天发出警告，并在某个机构已过期或文件无法读取时给出提示。支持包会在 `trustedCaCertificates` 中列出它们：每一个的名称、颁发者、到期日期和指纹，但绝不包含文件本身。

## 生产环境检查清单

Docker Compose 在一台服务器上为每个服务只运行一个副本，适合小团队和家庭实验室。在依赖它之前，请逐项检查这份清单。

| 方面 | 要做的事 |
| --- | --- |
| **密钥** | `config.env` 中没有任何值仍是 `please-change-this-to-random-value` 占位值。请参阅[生成随机密钥](#生成随机密钥)；对于以占位值 `DATABASE_PASSWORD` 启动过的安装，请参阅[更改数据库密码](#更改数据库密码)。只有你能读取 `config.env`：当服务器的其他用户能够读取它时，`npm run doctor` 会指出这一点，`npm run doctor -- --fix` 会纠正它。请参阅 [Keep secrets in your secret store](/docs/self-hosted/hardening#keep-secrets-in-your-secret-store)。 |
| **HTTPS** | 人们通过 HTTPS 访问 OneUptime，并且已设置 `HTTP_PROTOCOL=https`。请参阅 [设置 HTTPS](#设置-https)。 |
| **注册** | 团队成员都有账号后，在 Admin Dashboard 的 **设置 > 认证** 下关闭 **允许注册**。 |
| **登录链接** | 登录页面可以通过电子邮件发送登录链接，这需要邮件服务器。如果不需要，请在 Admin Dashboard 的 **设置 > 认证** 下关闭 **允许使用电子邮件链接登录**。请参阅 [使用电子邮件链接登录](/docs/introduction/your-account#使用电子邮件链接登录)。 |
| **防火墙** | 只有端口 80 和 443（以及 SSH）对互联网开放。OneUptime 只在 `127.0.0.1` 上发布 PostgreSQL 的端口 5400。你自己发布的其他端口，请用云服务商的防火墙关闭：`ufw` 规则不适用于 Docker 发布的端口。 |
| **开机启动** | Docker 在每次开机时启动，这样 OneUptime 在服务器重启后会重新运行。在使用 systemd 的服务器上，`systemctl is-enabled docker` 会输出 `enabled`；如果没有，请运行 `sudo systemctl enable docker`。安装程序会开启这一项，`npm start` 和 `npm run doctor` 会在它关闭时给出提示。 |
| **访问者地址** | Admin Dashboard 的 **OneUptime 健康状况** 页面没有提示多人从同一个地址登录。参见[访问者地址](#访问者地址)。 |
| **备份** | 每天备份 PostgreSQL，并把副本移出服务器。请参阅[备份与恢复](#备份与恢复)。已经演练过恢复：请参阅[灾难恢复](/docs/installation/disaster-recovery#演练恢复)。 |
| **电子邮件** | 已在 Admin Dashboard 的 **设置 > 通知 > 电子邮件** 下设置邮件服务器，以便 OneUptime 发送邀请和通知。请参阅 [SMTP](/docs/emails/smtp)。 |
| **磁盘** | 持续关注剩余空间。ClickHouse 会随保留的遥测数据增长（请参阅[规模与容量规划](/docs/installation/sizing)）；每个容器的日志上限为 50 MB（3 个轮转文件）。Docker 的数据根目录位于有增长空间的磁盘上：请参阅[把 OneUptime 的数据放到单独的磁盘上](#把-oneuptime-的数据放到单独的磁盘上)。 |
| **更新** | 至少每周更新一次 OneUptime。新版本发布频繁。请参阅 [更新 OneUptime](#更新-oneuptime)。 |
| **外部监控** | OneUptime 停止时，OneUptime 之外的某个人会收到通知。请参阅[从外部监控 OneUptime](#从外部监控-oneuptime)。 |
| **自身指标** | OneUptime 把它自己的指标、追踪和日志发送到它之外、会据此发出警报的系统。请参阅[监控 OneUptime](/docs/self-hosted/monitor-oneuptime)。 |
| **高可用性** | 如果需要，请迁移到 Kubernetes 上的 [Helm chart](https://artifacthub.io/packages/helm/oneuptime/oneuptime)。请参阅[迁移 OneUptime](/docs/installation/move)。 |

### 更改数据库密码

PostgreSQL 会一直使用创建时的密码，所以只更改 `config.env` 中的 `DATABASE_PASSWORD` 会让 OneUptime 无法连接自己的数据库。要为以占位值启动过的安装设置专属密码，请同时在 PostgreSQL 和 `config.env` 中更改它，然后重新启动 OneUptime：

```bash
NEW_PASSWORD=$(openssl rand -hex 32) &&
  echo "ALTER USER CURRENT_USER PASSWORD '$NEW_PASSWORD';" | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T postgres psql -v ON_ERROR_STOP=1 -U "$DATABASE_USERNAME" -d "$DATABASE_NAME"' &&
  sed -i "s/^DATABASE_PASSWORD=.*/DATABASE_PASSWORD=$NEW_PASSWORD/" config.env
npm start
```

如果你设置了 `DATABASE_BACKUP_PASSWORD` 和 `DATABASE_RESTORE_PASSWORD`，也请为它们填入新值。

## 备份与恢复

PostgreSQL 保存你配置的一切：监视器、事件、状态页面、用户。`npm run backup` 把它转储到 `Backups` 文件夹中的一个文件里，`npm start` 会安排它每晚运行。Enterprise Edition 还可以在 Admin Dashboard 中按计划把 PostgreSQL 和 ClickHouse 备份到你自己的存储中：请参阅[备份](/docs/installation/backups)。[灾难恢复](/docs/installation/disaster-recovery)说明了每种备份方式可能丢失多少数据，以及如何演练恢复。

:::steps
### 为备份脚本提供数据库密码

在 `config.env` 中将 `DATABASE_BACKUP_PASSWORD` 留空即可自动复用 `DATABASE_PASSWORD`（若使用外部 PostgreSQL，可单独设置备份密码）。

### 运行备份

```bash
npm run backup
```

它直接运行 Docker，无需 `sudo`，并写入 `Backups/db-<date>T<time>Z-v<version>.backup`，文件名取自它开始的时间（UTC）和生成它的 OneUptime 版本。备份成功后，它会删除比它早 `BACKUP_KEEP_DAYS` 天以上的备份（默认 14；0 表示全部保留）；当文件夹的剩余空间少于上一次备份的大小再多五分之一时，它会拒绝启动，以免占满数据库所在的磁盘。请另外备份 `config.env`（尤其是 `ENCRYPTION_SECRET`，或 `ENCRYPTION_SECRET_FILE` 指定的文件）。请以拥有 `config.env` 的用户或 root 身份运行它：其他人无法读取私有的 `config.env`。

每次运行都会把结果告诉 OneUptime，因此 Admin Dashboard 中的服务器设置会显示上一次备份何时完成，并在备份失败或上一次备份已超过一周时提示。转储失败的运行会说明这一点并以错误结束，这样 cron 任务也能察觉。

备份失败，或一周内没有生成任何备份，都会成为 OneUptime 健康状况中需要修复的问题，主管理员会通过他们的[故障通知](/docs/emails/email-providers#在邮件或探测器停止时收到通知)收到通知，并在备份恢复正常时再收到一次。

### 检查每晚的备份

`npm start` 会安排 `npm run backup` 在每天 03:00（这台服务器的时间）运行：以 root 身份运行时，使用 systemd 定时器 `oneuptime-backup.timer`；否则写入 `/etc/cron.d/oneuptime-backup`；再否则写入你的 crontab。每次计划运行都会把它做了什么写入 `Backups/backup.log`，并在转储之外为磁盘保留 2 GB 空闲空间（小于 20 GB 的磁盘保留十分之一）：空间不足时，它不会生成转储，服务器设置会显示备份因磁盘空间不足而失败。如果使用的是 systemd 定时器，下面的命令会显示它下次运行的时间：

```bash
systemctl list-timers oneuptime-backup.timer
```

如果在 crontab 中，`crontab -l` 会显示它。要在其他时间备份，请在 `config.env` 中设置 `BACKUP_AT`（例如 `BACKUP_AT=01:30`），然后运行 `npm start`。要关闭计划，请设置 `BACKUP_SCHEDULE=off`，然后运行 `npm start`。计划缺失或过期时，`npm run doctor` 会指出，`npm run doctor -- --fix` 会把它恢复。当 Enterprise Edition 的计划备份已开启，或你自己的 cron 任务运行 `npm run backup` 时，`npm start` 不会安排任何计划。`backup.sh` 和 `restore.sh` 从它们自己的文件夹运行，因此 `bash /opt/oneuptime/backup.sh` 在任何文件夹中都能运行。

### 检查备份能否恢复

写好了的备份还不等于能够恢复的备份。要检查一个备份，请运行：

```bash
npm run backup -- --verify
```

备份完成后，它会用 `pg_restore --exit-on-error` 把转储恢复到 Docker 中的一个临时 PostgreSQL 里，统计其中的项目数，然后删除这个临时 PostgreSQL。OneUptime 使用的任何内容都不会改变。如果转储无法恢复，这次运行会说明原因并以错误结束，转储会被保留。在 `config.env` 中设置 `BACKUP_VERIFY=weekly` 后，每晚的备份会每周检查一次它的转储；某次检查未通过后，则每晚都检查。

检查需要在 Docker 存放数据的位置有足够的空闲磁盘空间，用于存放数据库的第二份副本。空间不足，或 Docker 无法启动临时 PostgreSQL 时，检查不会运行：这次运行会说明原因并以错误结束，备份会被保留。每次检查都会把结果告诉 OneUptime，因此服务器设置会显示上一次成功恢复备份的时间，以及恢复花了多长时间。设置了 `BACKUP_VERIFY=weekly` 而 30 天内没有任何检查通过时，服务器设置会显示这些备份未被证明可以恢复。

### 把备份复制到服务器之外

与数据库位于同一块磁盘上的备份，无法在这块磁盘损坏后幸存。

在 `config.env` 中设置 `BACKUP_OFFSITE_DESTINATION` 后，`npm run backup` 会把它生成的每个备份复制到那里，检查副本的大小与备份相同，并删除那里比它早 `BACKUP_KEEP_DAYS` 天以上的副本，但绝不删除它刚刚生成的那个。它使用 `rclone/rclone` Docker 镜像中的 rclone 复制，因此无需安装任何东西。如果像默认那样留空，备份只保存在这台服务器上。`BACKUP_OFFSITE_DESTINATION` 可以是以下之一：

- `s3://my-bucket/oneuptime`：Amazon S3 存储桶中的一个文件夹。把存储桶的区域写入 `BACKUP_OFFSITE_REGION`（为空时为 `us-east-1`），把访问密钥写入 `BACKUP_OFFSITE_ACCESS_KEY_ID` 和 `BACKUP_OFFSITE_SECRET_ACCESS_KEY`；如果服务器的实例角色可以使用该存储桶，则两者都不用设置。
- 兼容 S3 的存储也同样可以，例如 MinIO、Cloudflare R2、Backblaze B2 或 Wasabi，并把它的地址写入 `BACKUP_OFFSITE_ENDPOINT`，例如 `https://<account-id>.r2.cloudflarestorage.com`。
- `sftp://backup@nas.example.com/oneuptime`：你通过 SSH 访问的服务器上的一个文件夹。路径从该服务器的根目录算起，因此 `sftp://backup@nas.example.com/~/oneuptime` 是 `backup` 的主文件夹中的一个文件夹，而 `nas.example.com:2222` 连接到端口 2222。它使用 `BACKUP_OFFSITE_SSH_KEY` 指定的私钥登录，否则使用 `~/.ssh/id_ed25519`、`id_ecdsa` 或 `id_rsa`，并且只登录密钥在 `~/.ssh/known_hosts` 中的服务器：先用 `ssh` 连接它一次，把它的密钥放进去。这些都是运行备份的用户的文件；每晚的备份以运行 `npm start` 的用户身份运行。
- `/mnt/nas/oneuptime`：这台服务器上的一个文件夹，例如挂载在那里的网络共享。

```bash title="config.env"
BACKUP_OFFSITE_DESTINATION=s3://my-bucket/oneuptime
BACKUP_OFFSITE_REGION=eu-west-1
BACKUP_OFFSITE_ACCESS_KEY_ID=your-access-key-id
BACKUP_OFFSITE_SECRET_ACCESS_KEY=your-secret-access-key
```

密钥或 SSH 账号需要能在那里写入、读取、列出和删除文件。`npm run doctor` 会用一个测试文件逐一执行这些操作，并指出哪一项失败，这样在当晚备份之前就能发现错误。密钥和口令绝不会显示出来，也不会写入 `Backups/backup.log`。只有 PostgreSQL 备份会被复制：下文介绍的 ClickHouse 备份不会。

复制失败时，备份会留在 `Backups` 文件夹中，这次运行会说明原因并以错误结束，服务器设置会把备份显示为失败：它会说明上一次备份没有复制到服务器之外。否则，服务器设置会说明上一次备份是已复制到服务器之外，还是只在这台服务器上。

要连同恢复所需的 `ENCRYPTION_SECRET` 一起复制 `config.env`，请设置 `BACKUP_OFFSITE_INCLUDE_CONFIG=true`，并在 `BACKUP_OFFSITE_PASSPHRASE` 中设置一个较长的口令。`config.env` 会用该口令加密，以 `config-<date>T<time>Z-v<version>.env.enc` 的名称复制到每个备份旁边。要读取它，请使用 OpenSSL 1.1.1 或更高版本，它会询问口令：

```bash
openssl enc -d -aes-256-cbc -md sha256 -pbkdf2 -iter 600000 -in config-<date>T<time>Z-v<version>.env.enc -out config.env
```

请把口令保存在这台服务器以外的地方，例如密码管理器中：没有它，就无法读取 `config.env` 的副本。
:::

只有服务器本机能访问 PostgreSQL：它在 `127.0.0.1` 的端口 5400 上应答。要从另一台机器备份它，请在那台机器上打开一条 SSH 隧道，然后连接那台机器自己的端口 5400：

```bash
ssh -N -L 5400:127.0.0.1:5400 you@oneuptime.example.com
```

:::details 在私有网络地址上发布 PostgreSQL
如果私有网络中的某个工具必须不经隧道访问 PostgreSQL，请同时把它发布在服务器在该网络中的地址上，并使用单独的端口。在 `docker-compose.yml` 旁边创建 `docker-compose.override.yml`；`npm start` 和 `npm run update` 会读取它：

```yaml title="docker-compose.override.yml"
services:
  postgres:
    ports:
      - "10.0.0.5:5401:5432"
```

把 `10.0.0.5` 换成服务器自己的私有地址，绝不要使用公网地址，并先为 PostgreSQL 设置专属密码（请参阅 [更改数据库密码](#更改数据库密码)）。然后运行 `npm start`，PostgreSQL 也会在该地址的端口 5401 上应答。
:::

ClickHouse 把遥测数据保存在 Docker 卷 `oneuptime_clickhouse` 中。如需随 PostgreSQL 一并备份 ClickHouse：

- **小型实例**：传入 `--with-clickhouse`（运行 `npm run backup -- --with-clickhouse`，或在 `config.env` 中设置 `BACKUP_CLICKHOUSE=true`），将每个 ClickHouse 表导出到 `Backups/clickhouse-<date>T<time>Z-v<version>/`。
- **大流量遥测（原生 `BACKUP DATABASE`）**：在 `config.env` 中将 `CLICKHOUSE_BACKUP_DESTINATION` 设为 ClickHouse 写入备份的位置，然后运行 `npm run backup -- --clickhouse-native-backup`（或设置 `CLICKHOUSE_NATIVE_BACKUP=true`）。`File('clickhouse-{BACKUP}/')` 无需任何设置，把备份保存在 `oneuptime_clickhouse` 卷中；`S3('https://my-bucket.s3.amazonaws.com/oneuptime/clickhouse-{BACKUP}', 'ACCESS_KEY', 'SECRET_KEY')` 把备份保存在服务器之外。ClickHouse 以压缩形式写入备份，数据行不经过脚本。

`--with-clickhouse` 只把每个存有数据行的表保存一次，不保存建在其上的表和视图，这些由 OneUptime 自己重新创建。数据行以未压缩的形式写入，文件夹空间不足时会拒绝运行。两种方式都不会保存安全事件的地址保管库和用户保管库，它们只在 30 天内记录某个地址或用户是谁。

在原生备份的目标中，`{BACKUP}` 会替换为转储的名称，因此每个备份都有自己的位置：ClickHouse 不会覆盖任何备份，所以含有 `{DAY}` 的目标会在一个月后、当天的备份已经存在时失败。`File(...)` 备份需要 ClickHouse 磁盘上有空闲空间，空间不足时会拒绝运行；它会随转储一起删除。S3 中的备份会一直保留，直到存储桶自身的生命周期规则将其删除。密钥绝不会出现在命令行上，也不会出现在备份的输出中。

当一次运行中的 ClickHouse 部分失败时，这次运行会以错误结束，服务器设置会把备份显示为失败：它会说明 PostgreSQL 已备份，但 ClickHouse 备份失败。

如需随 PostgreSQL 一并恢复 ClickHouse，请运行 `npm run restore -- --with-clickhouse`。它会先把导出内容恢复到一个新的 ClickHouse 数据库中，然后才用它替换 OneUptime 的数据库，原数据库会以 `oneuptime_old_<time>` 的名称保留，但不含其物化视图。如果某一步失败，ClickHouse 的数据库会保持原样。确认恢复后的数据无误后，使用恢复结束时打印的命令删除旧数据库。

要改为恢复原生备份，请运行 `npm run restore -- --clickhouse-native-restore`：它会以同样的方式恢复。备份会把存放位置（不含密钥）写在转储旁边的 `Backups/clickhouse-<date>T<time>Z-v<version>/native-backup.txt` 中，因此 S3 中的备份会使用 `CLICKHOUSE_BACKUP_DESTINATION` 中的密钥恢复。当备份没有导出时，`--with-clickhouse` 也会恢复它。要从其他位置恢复，请指定该位置：`npm run restore -- --clickhouse-native-restore="File('clickhouse-2026-12-01T0215Z-v18.3.0/')"`。

要恢复 PostgreSQL，请保持 PostgreSQL 运行，并在 `config.env` 中设置 `DATABASE_RESTORE_*`（`DATABASE_RESTORE_PASSWORD` 留空时会复用 `DATABASE_PASSWORD`）。然后运行 `npm run restore`（或 `bash restore.sh`）：它会恢复 `Backups` 文件夹中最新的备份；在询问之前，它会显示该备份的创建时间、已有多久、大小以及生成它的版本，并列出最新的五个。要恢复另一个备份，请指定它：`npm run restore -- db-2026-12-01T0215Z-v18.3.0.backup`，或把 `DATABASE_RESTORE_FILENAME` 设为它的名称。旧版本命名为 `db-<day of the month>.backup` 的备份也以同样的方式恢复。在询问之前，它还会检查 `ENCRYPTION_SECRET` 是否就是加密该备份时所用的密钥，如果不是就会停止：请把 `ENCRYPTION_SECRET` 设为它在生成该备份的安装上的值，然后再次运行。

恢复过程会自己停止 OneUptime，并在结束时重新启动它，所以请让 OneUptime 保持运行。在做出任何更改之前，它会把数据库的当前状态保存到 `Backups/before-restore-<date>T<time>Z-v<version>.backup`（`npm run restore -- --no-safety-backup` 会跳过这一步）。它把备份恢复到一个新数据库中，把它升级到已安装的 OneUptime 版本，然后才用它替换 OneUptime 的数据库，原数据库会以 `oneuptimedb_old_<time>` 的名称保留。如果某一步失败，它会说明是哪一步，OneUptime 的数据库会保持原样。确认恢复后的数据无误后，使用恢复结束时打印的命令删除旧数据库。

备份可以恢复到生成它的 OneUptime 版本或更新的版本上。要回到旧版本，请先在 `config.env` 中把 `APP_TAG` 设为该版本并运行 `npm run update`，然后恢复由该版本生成的备份。使用你自己的 PostgreSQL（`DATABASE_RESTORE_HOST`）时，它的用户需要有创建数据库的权限（`ALTER USER <user> CREATEDB;`），并且必须拥有 OneUptime 的数据库或是超级用户。

> [!CAUTION]
> `restore.sh` 会用备份替换整个数据库：自备份生成以来的任何更改都会从 OneUptime 中消失。它在开始之前会询问；请检查它显示的备份和数据库名称。

## 只运行你需要的部分

许多服务器运行 OneUptime 只为一项工作，例如监控网站并发布状态页面。主管理员可以在 Admin Dashboard 的 **设置 > 产品** 中，为服务器上的所有项目一次性关闭没人使用的产品。

- **预设** 一键设置所有开关：**监控与状态页面** 保留监视器、事件、值班、状态页面和计划维护；**事件响应** 再加上警报、SLOs、工作流和运行手册；**全部** 保留所有产品。**逐个选择产品** 可切换单个产品。用户、团队和项目设置始终开启。
- 已关闭的产品会从每个项目的 **产品** 菜单、首页和搜索中消失，**项目设置 > 产品** 会将其显示为已关闭。指向其某个页面的链接会说明该产品已在此服务器上关闭，以及谁可以开启它。
- API、工作流以及 Slack、Microsoft Teams 和 Mattermost 应用拒绝创建、更改或删除该产品的记录，询问 AI 也会将其排除在外。读取仍然有效，因为保持开启的产品会显示其他产品的记录：事件会列出它的监视器。
- OneUptime AI 不会对该产品启动任何工作：不会进行调查、起草事后分析、修复、代码修复或洞察。在运行手册关闭期间，运行手册仍会按其自身的计划、Webhook 和规则运行，其他任何东西都不会启动它：无论是人、自动修复、OneUptime AI 还是安全剧本。
- 不会删除任何内容，已经在运行的内容会继续运行：监视器继续检查，已发布的状态页面保持在线，遥测数据也会继续到达，除非你同时停止数据接收。重新开启的产品会恢复原样。

要以代码方式设置产品，请在 `config.env` 中把 `SERVER_PRODUCTS`（Helm：`products.onThisServer`）设为 `everything`、`monitoring-and-status-pages`、`incident-response`，或按键名列出要保持开启的产品，例如 `monitors,incidents,on-call,status-pages`。这是一个初始值：一旦管理员保存了 **设置 > 产品**，就以其保存的内容为准。

### 监控与状态页面配置方案

对于只监控网站和 API 并发布状态页面的服务器，请在 `config.env` 中设置以下值，然后运行 `npm start`：

```bash
SERVER_PRODUCTS=monitoring-and-status-pages
DISABLE_TELEMETRY_INGESTION=true
GLOBAL_RUNNER_REPLICAS=0
MQTT_INGEST_ENABLED=false
```

| 设置 | 作用 |
| --- | --- |
| `SERVER_PRODUCTS=monitoring-and-status-pages` | 每个项目提供监视器、事件、值班、状态页面和计划维护。 |
| `DISABLE_TELEMETRY_INGESTION=true` | OneUptime 不保存发送给它的任何日志、指标、追踪或性能剖析数据。探测器转发的 SNMP Trap 也不会作为日志保存，但仍会通过监视它们的监视器产生事件和警报。日志、指标、追踪、性能配置文件和异常显示为已关闭。 |
| `GLOBAL_RUNNER_REPLICAS=0` | `global-runner` 服务不会启动。只有运行手册和 OneUptime AI 的代码修复会用到它。 |
| `MQTT_INGEST_ENABLED=false` | 关闭 IoT 设备发送数据所用的 MQTT 监听器。 |

仍有六个服务在运行：`ingress`、`app`、`probe-1`、`postgres`、`clickhouse` 和 `valkey`。ClickHouse 会保留，因为监视器把结果和日志保存在其中。在 Kubernetes 上，请在 Helm values 中设置 `products.onThisServer: monitoring-and-status-pages`、`telemetry.disableIngestion: true` 和 `globalRunner.enabled: false`。

**所需资源。** 在 18.3.0 版本上用 Docker Compose 测量，每个服务都限制在相同的 4 个 CPU 核心上，与 4 核服务器相同。内存为 `docker stats` 报告的值，取间隔 30 秒的五次读数的平均值：

| 服务 | 空闲时 | 100 个监视器 |
| --- | --- | --- |
| `ingress` | 397 MiB | 389 MiB |
| `app` | 623 MiB | 659 MiB |
| `probe-1` | 196 MiB | 173 MiB |
| `postgres` | 186 MiB | 198 MiB |
| `clickhouse` | 550 MiB | 574 MiB |
| `valkey` | 12 MiB | 13 MiB |
| 合计 | 1,964 MiB | 2,006 MiB |

空闲时是指 OneUptime 就绪 10 分钟后、没有任何监视器时。100 个监视器是指添加 100 个每分钟检查一次的 Website 监视器和一个显示它们的公开状态页面 30 分钟后。OneUptime 启动期间，各服务会在一两分钟内用得更多：合计最多 3,639 MiB。空闲时，没有哪个服务使用超过十分之一个 CPU 核心。

这 30 分钟后，PostgreSQL 的数据占用 189 MiB，ClickHouse 的数据占用 322 MiB，几乎全是 ClickHouse 自己的日志：监视器的检查结果占用不到 2 MiB。

因此，这个配置方案可以运行在 4 个 CPU 核心、6 GB 内存的服务器上，还为系统、Docker 和更新留有余量。`ingress` 中的 nginx 为每个核心启动一个 worker，因此在核心更多的服务器上会用得更多：32 核时约 655 MiB。

在默认设置下，一个探测器一次最多检查 50 个监视器：5 个 worker（`GLOBAL_PROBE_1_MONITORING_WORKERS`），每个检查 10 个监视器（`GLOBAL_PROBE_1_MONITOR_FETCH_LIMIT`）。它一有空位就请求更多，因此每分钟不限于 50 个监视器：用 252 个每分钟检查一次的网站、API 和端口监视器测量时，它每分钟都检查了其中每一个。上面的测量保留了这些默认设置：探测器每分钟都检查了 100 个监视器中的每一个。落后的探测器会在管理员仪表板的 OneUptime 健康状况中提示：在 `config.env` 中调高其中任一设置，让它一次检查更多。

## 内存上限

在 Docker 可用内存少于 16 GB 的服务器上，`npm start` 会为每个服务设定各自的内存上限，并写入 `config.env`。这样，在负载高峰时，单个服务会在自己的上限内运行，而不会耗尽整台服务器的内存。连同 PostgreSQL 的共享缓冲区，这些上限合计约占内存的五分之四，`npm start` 会输出它设定的值。

| 设置 | 限制的对象 | 占内存的比例 | 至少 |
| --- | --- | --- | --- |
| `APP_NODE_MAX_HEAP_MB` | `app` 的 Node.js 堆，单位 MB | 1/4 | 1536 MB |
| `CLICKHOUSE_MAX_SERVER_MEMORY_USAGE` | ClickHouse，单位字节 | 1/3 | 1024 MB |
| `VALKEY_MAX_MEMORY` | Valkey | 1/16 | 256 MB |
| `GLOBAL_PROBE_1_NODE_MAX_HEAP_MB` | `probe-1` 的 Node.js 堆，单位 MB | 1/16 | 384 MB |
| `GLOBAL_PROBE_1_MEMORY_LIMIT` | 整个 `probe-1`：它的 Node.js 进程和合成运行所用的浏览器 | — | 2048 MB |
| `INGRESS_NODE_MAX_HEAP_MB` | `ingress` 的 Node.js 堆，单位 MB | 1/20 | 384 MB |
| `GLOBAL_RUNNER_NODE_MAX_HEAP_MB` | `global-runner` 的 Node.js 堆，单位 MB | 1/20 | 384 MB |

`GLOBAL_PROBE_1_MEMORY_LIMIT` 在每台设定它的服务器上都是 2048 MB：足够容纳探测器和一次最多 1.5 GiB 的合成运行，因此 `probe-1` 一次只进行一次合成运行，启动时日志会说明这一点。它不计入那五分之四，因为一次运行的浏览器通常占用 600 到 900 MiB，且只在运行期间占用内存。只要 `config.env` 设定了 `GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_CONCURRENCY` 或 `GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_PROCESS_TREE_RSS_BYTES`，`npm start` 就不给 `probe-1` 设定上限，并在每次启动时提示：18.3.0 及更早版本的 `config.env` 将它们设为 `4` 和 `1610612736`，即同时进行四次运行、每次最多 1.5 GiB，2048 MB 容纳不下。清空这两项即可设定该上限。

`npm start` 会填写为空或缺失的设置，并保留你设定的值：你清空的设置会在下次启动时重新计算。内存在 16 GB 及以上时，它不设定任何值，每个服务保留自己的默认值。使用低内存覆盖配置时它也不设定，因为该覆盖配置会自行限制每个容器。在这些设置出现之前安装的实例，在 `config.env` 中有 `VALKEY_MAX_MEMORY=2gb`，`npm start` 会保留它：当它提示上限合计占内存过多时，请清空该设置。

`npm start` 还会把它计算上限时所依据的内存写入 `config.env`，即 `ONEUPTIME_MEMORY_SIZED_FOR`。当 Docker 的内存变化超过 5% 时（例如你调整了服务器的规格），它会重新计算仍为它所写值的每个上限。内存在 16 GB 及以上且没有使用扩展覆盖配置时，它会清空这些上限，让每个服务重新使用自己的默认值。它会输出它更改的每个上限。你更改过的上限保持你设定的值；当它少于 `npm start` 会给出的值的一半时，`npm start` 会在每次启动时提示。

需要超出上限内存的 Node.js 服务会在日志中留下 `JavaScript heap out of memory` 并停止，然后重新启动。如果它反复重启，`npm run doctor` 会指出需要调高的设置。ClickHouse 会拒绝会使其超出上限的查询，已满的 Valkey 会拒绝写入，遥测的发送方会重试这些写入。`probe-2` 使用 `GLOBAL_PROBE_2_NODE_MAX_HEAP_MB`，`npm start` 把它留给你设置。

使用扩展覆盖配置时，`npm start` 会在每台服务器上（包括 16 GB 及以上的服务器）计算这些上限，并一并计算覆盖配置中 `worker`、`critical-worker` 和 `telemetry-writer` 服务的堆。它的 Valkey 使用 `SCALE_VALKEY_MAX_MEMORY`（为空时为 4 GB），而不是 `VALKEY_MAX_MEMORY`，PostgreSQL 使用 1 GB 的共享缓冲区。因此其他服务分得的比例更小，每个副本各算一份堆，ClickHouse 使用内存的 85% 中剩下的部分。任何堆都不会超过 8096 MB，即镜像自己的默认值。

| 设置 | 限制的对象 | 占内存的比例 | 至少 |
| --- | --- | --- | --- |
| `APP_NODE_MAX_HEAP_MB` | `app` 的 Node.js 堆，单位 MB | 1/8 | 1536 MB |
| `WORKER_NODE_MAX_HEAP_MB` | 每个 `worker` 的 Node.js 堆，单位 MB | 1/28 | 512 MB |
| `CRITICAL_WORKER_NODE_MAX_HEAP_MB` | 每个 `critical-worker` 的 Node.js 堆，单位 MB | 1/28 | 512 MB |
| `TELEMETRY_WRITER_NODE_MAX_HEAP_MB` | 每个 `telemetry-writer` 的 Node.js 堆，单位 MB | 1/40 | 384 MB |
| `CLICKHOUSE_MAX_SERVER_MEMORY_USAGE` | ClickHouse，单位字节 | 85% 中剩下的部分 | 1024 MB |
| `GLOBAL_PROBE_1_NODE_MAX_HEAP_MB` | `probe-1` 的 Node.js 堆，单位 MB | 1/32 | 384 MB |
| `GLOBAL_PROBE_1_MEMORY_LIMIT` | 整个 `probe-1`：它的 Node.js 进程和合成运行所用的浏览器 | 1/8 | 2048 MB |
| `INGRESS_NODE_MAX_HEAP_MB` | `ingress` 的 Node.js 堆，单位 MB | 1/40 | 384 MB |
| `GLOBAL_RUNNER_NODE_MAX_HEAP_MB` | 每个 `global-runner` 的 Node.js 堆，单位 MB | 1/40 | 384 MB |

在每个层都运行两个副本的 16 GB 服务器上，这些上限合计占内存的 85%。`probe-1` 在 16 GB 服务器上一次进行一次合成运行，在 32 GB 上同时进行两次，在 64 GB 上同时进行四次。当 `WORKER_REPLICAS`、`CRITICAL_WORKER_REPLICAS` 或 `TELEMETRY_WRITER_REPLICAS` 运行更多副本、使上限合计超过内存的十分之九时，`npm start` 会指出需要调低的设置。在 16 GB 及以上的服务器上去掉该覆盖配置后，`npm start` 会清空它写入的上限。

## 低内存与扩展配置档

除 `docker-compose.yml` 外，还随附两个 Compose 覆盖文件，无需修改基础文件即可为资源受限主机或多核服务器调整 OneUptime 规模。

### 低内存覆盖配置（4–8 GB 服务器）

叠加 `docker-compose.low-ram.yml` 可限制容器内存、调优 PostgreSQL（`shared_buffers=128MB`、`effective_cache_size=384MB`、`max_connections=100`）、限制 Valkey（`VALKEY_MAX_MEMORY=256mb`）与 ClickHouse 标记缓存（`64 MiB` / `32 MiB`）、关闭遥测采集并跳过 `global-runner`：

```ini title="config.env"
ONEUPTIME_COMPOSE_OVERLAY=low-ram
SERVER_PRODUCTS=monitoring-and-status-pages
```

```bash
npm start
```

该覆盖配置把 `ingress` 限制在 512 MiB，并把其中的 nginx 限制为两个 worker，而不是每个核心一个，因此在核心更多的服务器上也不需要更多内存。如需其他数量，请在 `config.env` 中设置 `NGINX_WORKER_PROCESSES`，然后再次运行上面的命令：每个 worker 约占 7 MiB，在 18.3.0 版本上使用四个 worker 时，`ingress` 用了 359 MiB。

只要 `config.env` 指定了该覆盖配置，`npm start`、`npm run update` 和其他 npm 脚本就会加上它；如果你保留了 `docker-compose.override.yml`，还会把它加在后面。`SERVER_PRODUCTS=monitoring-and-status-pages` 为每个项目提供该覆盖配置所针对的产品：监控、状态页面、事件和值班。使用该覆盖配置时，无论 `SERVER_PRODUCTS` 怎么设置，遥测摄取都保持关闭。

在 Docker 可用内存少于 8 GB 的服务器上，安装程序会询问是否运行此配置档，在终端中运行的 `npm start` 也会询问：答案会写入 `config.env`，`ONEUPTIME_COMPOSE_OVERLAY=none` 会记住“否”，这样两者都不会再询问。要运行完整的服务栈，请设置 `ONEUPTIME_COMPOSE_OVERLAY=none`，并把 `SERVER_PRODUCTS` 设为你需要的产品，然后运行 `npm start`。像本指南以前所说的那样在 `COMPOSE_FILE` 中指定该覆盖配置的 `config.env` 仍然有效。

### 扩展覆盖配置与可选配置档（16+ GB 服务器）

叠加 `docker-compose.scale.yml` 可提高 PostgreSQL、ClickHouse 和 Valkey 的内存上限，并可按需使用 Docker Compose 配置档隔离独立的 `worker`、`critical-worker`、`telemetry-writer` 和 `pgbouncer` 层：

```ini title="config.env"
COMPOSE_FILE=docker-compose.yml:docker-compose.scale.yml
COMPOSE_PROFILES=worker,critical-worker,telemetry-writer,pgbouncer
DISABLE_QUEUE_WORKERS=true
WORKER_QUEUES=-critical
TELEMETRY_WRITER_URL=http://telemetry-writer:3002
DATABASE_HOST=pgbouncer
DATABASE_PORT=6432
```

把这些放进 `config.env`，只保留你使用的配置档以及下表中它们的设置，然后运行 `npm start`。`npm start` 和 `npm run update` 使用 `config.env` 运行 Compose，因此两者都会保留该覆盖配置及其配置档。`COMPOSE_PROFILES` 列出你使用的每个配置档：使用自带的 ClamAV 时为 `COMPOSE_PROFILES=clamav,worker`。它们也会保留 `docker-compose.override.yml`：只有在未设置 `COMPOSE_FILE` 时，Compose 才会自行读取它，因此它们会把它加在 `COMPOSE_FILE` 指定的文件之后。

| 配置档 | 新增内容 | 对应的 `config.env` 设置 |
| --- | --- | --- |
| `worker` | 专用 BullMQ 队列工作进程（`WORKER_REPLICAS`，默认为 `2`）。 | 设置 `DISABLE_QUEUE_WORKERS=true`，让 `app` 仅处理 API、界面与数据采集。 |
| `critical-worker` | 只处理值班呼叫与升级、探测器的结果、遥测监视器的评估以及新事件的后续处理的工作进程，因此大量涌入的遥测数据不会拖慢它们（`CRITICAL_WORKER_REPLICAS`，默认为 `2`）。 | 设置 `WORKER_QUEUES=-critical`，让 `app` 和 `worker` 把这些队列留给它们。 |
| `telemetry-writer` | 固定规模的 ClickHouse 汇聚写入层（`TELEMETRY_WRITER_REPLICAS`，默认为 `2`）。 | 设置 `TELEMETRY_WRITER_URL=http://telemetry-writer:3002`。 |
| `pgbouncer` | 监听内部端口 `6432` 的 PgBouncer 事务级连接池。 | 设置 `DATABASE_HOST=pgbouncer` 与 `DATABASE_PORT=6432`。 |

当 `config.env` 把工作交给一个不会运行的层时，`npm start` 会在启动任何内容之前停止，并说明需要添加什么：设置了 `DISABLE_QUEUE_WORKERS=true` 却没有 `worker` 服务，队列就无人处理，因此不会发送任何通知，也不会运行任何计划任务；设置了 `WORKER_QUEUES=-critical` 却没有 `critical-worker` 服务，呼叫就无人处理。当某个层运行在另一台服务器上时（例如共享这台服务器的 Valkey 的 worker），请在 `config.env` 中指定它，例如 `ONEUPTIME_TIERS_ON_OTHER_HOSTS=worker`。

`worker` 容器只启动队列工作进程（`APP_ROLE=worker`），`telemetry-writer` 容器只启动遥测端点（`APP_ROLE=telemetry-writer`）：两者都不提供 API、界面或文档，也不监听基于 gRPC 的 OTLP 或 MQTT。如需让其中之一同时启动 API、界面和文档，请在 `config.env` 中设置 `WORKER_APP_ROLE=all` 或 `TELEMETRY_WRITER_APP_ROLE=all`。`critical-worker` 容器只启动关键队列的工作进程（`APP_ROLE=critical-worker`、`WORKER_QUEUES=critical`），无论 `config.env` 中的 `WORKER_QUEUES` 为其他容器设定了什么。

使用该覆盖配置时，`npm start` 会按服务器计算每个服务的内存上限，包括 `worker` 和 `telemetry-writer` 的堆，如上文的内存上限一节所述。

你也可以直接在 `config.env` 中通过 `POSTGRES_SHARED_BUFFERS`、`POSTGRES_EFFECTIVE_CACHE_SIZE`、`POSTGRES_MAX_CONNECTIONS`、`POSTGRES_WORK_MEM`、`POSTGRES_MAINTENANCE_WORK_MEM`、`POSTGRES_AUTOVACUUM_WORK_MEM`、`POSTGRES_AUTOVACUUM_MAX_WORKERS`、`CLICKHOUSE_MAX_CONCURRENT_QUERIES`、`CLICKHOUSE_MAX_SERVER_MEMORY_USAGE_RATIO`、`CLICKHOUSE_MARK_CACHE_SIZE`、`CLICKHOUSE_INDEX_MARK_CACHE_SIZE` 以及 Valkey 的内存来微调数据存储的上限：在此覆盖配置下，Valkey 的内存是 `SCALE_VALKEY_MAX_MEMORY`（为空时为 `4gb`），而不是 `VALKEY_MAX_MEMORY`。

使用 `pgbouncer` 配置档时，PostgreSQL 只能看到 PgBouncer 连接池打开的连接：最多 `PGBOUNCER_DEFAULT_POOL_SIZE` 个（默认 200），上限为 `PGBOUNCER_MAX_DB_CONNECTIONS`。这些连接全部被占用后，语句会在 PgBouncer 中等待，并在 `PGBOUNCER_QUERY_WAIT_TIMEOUT`（30 秒）之后被拒绝。**健康状况 > 容量** 读取 PgBouncer 的连接池：一旦某条语句在其中等待了一秒，或者在相隔一秒的两次读取中都有语句在等待，**PostgreSQL 连接** 就接近其上限，主管理员会收到一封邮件。已满但没有任何等待的连接池是健康的。请在 `config.env` 中调高 `PGBOUNCER_DEFAULT_POOL_SIZE`，但不超过 `PGBOUNCER_MAX_DB_CONNECTIONS`（默认 450）和 `POSTGRES_MAX_CONNECTIONS`（默认 500），需要更多时也一并调高它们，然后运行 `npm start`。或者给 PostgreSQL 更多 CPU，让每条语句占用连接的时间更短。

要让该覆盖配置及其配置档在 `npm start` 和 `npm run update` 中保持开启，请在 `config.env` 中设置它们：`COMPOSE_FILE=docker-compose.yml:docker-compose.scale.yml`，以及列出你运行的配置档的 `COMPOSE_PROFILES`，例如 `worker,pgbouncer`。`config.example.env` 列出了该覆盖配置读取的每项设置。

要了解服务器是否需要该覆盖配置，请打开 **Admin Dashboard → OneUptime 健康状况 → 容量**。在 **容量规划** 下，它把服务器过去 30 天接收的遥测数据与[起步档位](/docs/installation/sizing#起步档位)进行对照，并输出运行 `medium` 配置档各层的 `config.env` 行（已与 `config.env` 中已指定的文件和配置档合并），以及随后要运行的 `npm start`。

## 把 OneUptime 的数据放到单独的磁盘上

PostgreSQL、ClickHouse、Valkey 和 ClamAV 把数据保存在 Docker 卷中，位于 Docker 的数据根目录下：除非你移动过它，否则是 `/var/lib/docker`。在大多数云服务器上，它位于较小的系统盘上，即使另外挂载了一块更大的数据盘也是如此，于是 OneUptime 会占满系统盘，而让更大的磁盘空着。当 Docker 的数据根目录位于小于 100 GB 的磁盘上、同时挂载了一块更大的磁盘时，`npm start` 会发出警告；当其所在磁盘的空闲空间少于五分之一时，`npm start` 和 `npm run doctor` 会发出警告。要查看 Docker 把数据保存在哪里，以及该磁盘还有多少空间：

```bash
df -h "$(docker info --format '{{.DockerRootDir}}')"
```

以下步骤把 Docker 的数据根目录连同 OneUptime 的数据一起迁移到挂载在 `/data` 的磁盘上：请把它替换为你的磁盘的挂载点。从第一步开始直到再次启动，OneUptime 都处于停止状态，数据越多，复制所需的时间越长。如果 Docker 使用 containerd 镜像存储，镜像会留在系统盘上的 `/var/lib/containerd` 中：OneUptime 的数据照样会迁移。在新服务器上没有需要复制的内容：在第一次运行 `npm start` 之前，按第三步所说设置 `data-root`，然后运行 `sudo systemctl restart docker`。

:::steps
### 停止 OneUptime 和 Docker

在 `oneuptime` 文件夹中：

```bash
npm stop
sudo systemctl stop docker docker.socket
```

### 把 Docker 的数据复制到该磁盘

```bash
sudo mkdir -p /data/docker
sudo rsync -aHAX --numeric-ids /var/lib/docker/ /data/docker/
sudo mv /var/lib/docker /var/lib/docker.old
```

`rsync` 会保留每个文件的所有者和权限：如果服务器上没有它，请先安装。旧的数据根目录会以新名称保留，直到 OneUptime 从新目录运行起来。

### 让 Docker 使用它

在 `/etc/docker/daemon.json` 中设置 `data-root`。如果该文件不存在，请用以下内容创建它：

```json title="/etc/docker/daemon.json"
{
  "data-root": "/data/docker"
}
```

如果该文件已存在，请把 `data-root` 这一行添加到它的大括号内，并在它与前一行之间加一个逗号。

### 启动 Docker 和 OneUptime

```bash
sudo systemctl start docker
docker info --format '{{.DockerRootDir}}'
npm start
```

第二条命令会输出 `/data/docker`。如果 Docker 或 OneUptime 无法启动，请恢复原状：运行 `sudo systemctl stop docker docker.socket`，从 `/etc/docker/daemon.json` 中删除 `data-root` 这一行，运行 `sudo mv /var/lib/docker.old /var/lib/docker` 和 `sudo systemctl start docker`，然后运行 `npm start`。

### 删除旧副本

当 OneUptime 像以前一样显示你的监视器、事件和遥测数据后：

```bash
sudo rm -rf /var/lib/docker.old
```
:::

### 扩大磁盘

当 Docker 保存数据的磁盘快满时，云服务器可以在 OneUptime 运行期间就地扩大它。先在云服务商的控制台中扩大磁盘，然后在服务器上扩展它的分区和文件系统。要查看它们是哪个分区和文件系统：

```bash
df -hT "$(docker info --format '{{.DockerRootDir}}')"
lsblk
```

对于 `/dev/nvme0n1` 的分区 1 上的 ext4 文件系统：

```bash
sudo growpart /dev/nvme0n1 1
sudo resize2fs /dev/nvme0n1p1
```

对于 XFS，请改用 `sudo xfs_growfs` 加上它的挂载点来扩展文件系统，例如 `sudo xfs_growfs /`。没有分区的磁盘只需扩展它的文件系统。使用 LVM 时，先扩展分区，然后扩展物理卷，再扩展逻辑卷及其文件系统，例如 `sudo pvresize /dev/sda2` 和 `sudo lvextend -r -l +100%FREE /dev/mapper/rl-root`。`growpart` 来自 `cloud-guest-utils` 软件包（在基于 RHEL 的系统上为 `cloud-utils-growpart`）。

## 执行日常操作

OneUptime 安装文件夹中的 `./oneuptime` 用于执行 Docker Compose 安装的日常操作。每个操作只作用于此安装的 Compose 项目：没有任何命令会停止或删除服务器上其他任何东西的容器、镜像或卷。

```bash
./oneuptime start              # start OneUptime with config.env
./oneuptime stop               # stop it, and keep its data
./oneuptime restart worker     # restart one service
./oneuptime status             # its containers, then what needs attention
./oneuptime logs app           # the last 100 lines of the app's log
./oneuptime logs app -f        # and follow it
./oneuptime doctor             # check the installation
./oneuptime update             # update to the latest release
./oneuptime backup             # back up its data
./oneuptime help               # every command
```

`logs`、`ps`、`stop` 和 `restart` 只需要 Docker，因此在没有 Node.js 或 npm 的服务器上也能使用。其他命令运行与 `npm start`、`npm run update` 等相同的脚本，需要 Node.js 但不需要 npm，只有 `upgrade` 例外，它与 `npm run upgrade` 一样需要 npm。npm 脚本仍然可用。请在 `--` 之后把服务交给 `npm run logs`，例如 `npm run logs -- app`：npm 会警告 `--services=app` 将停止工作。当 `./oneuptime doctor` 运行 doctor 时，它的修复方法会给出 `./oneuptime` 命令。

### 更改地址、HTTPS 或产品

安装程序会询问大家打开 OneUptime 时使用的地址、他们如何通过 HTTPS 连接以及它运行哪些产品，但只在新服务器上询问。`./oneuptime configure` 会在你已有的安装上询问同样的问题。每个问题都会显示 `config.env` 中的当前值，按 Enter 即可保留。它只更改你改过的设置，然后用这些设置启动 OneUptime。

```bash
./oneuptime configure
```

要在不被询问的情况下给出答案（例如在脚本中）：

```bash
./oneuptime configure --host oneuptime.example.com --https letsencrypt --email ops@example.com --products everything
```

`--https` 接受 `http`、`letsencrypt` 或 `proxy`（你自己的反向代理）。`--products` 接受 `everything`、`monitoring-and-status-pages` 或 `incident-response`。添加 `--no-restart` 可以只更改 `config.env` 而不启动 OneUptime。

要读取或更改某一项设置，然后用它启动 OneUptime：

```bash
./oneuptime config get HOST
./oneuptime config set SERVER_PRODUCTS monitoring-and-status-pages
./oneuptime start
```

`config set` 会说明哪些服务读取该设置，`./oneuptime start` 会用它重新创建这些服务。对于 OneUptime 任何部分都不读取的名称，它会拒绝，并给出你可能想要的设置。

### 服务器启动时启动 OneUptime

```bash
./oneuptime enable-boot
```

这会让 systemd 在服务器启动时启动 Docker。随后 Docker 会再次启动 OneUptime 的容器。

## 更新 OneUptime

先备份，然后运行：

```bash
git checkout release
npm run update
```

`npm run update` 会把 `config.example.env` 中的新设置添加到你的 `config.env`（你自己的值保持不变），拉取新镜像并重启 OneUptime。与 `npm start` 一样，它最后输出 **OneUptime is up!**

新设置会添加到 `config.env` 的末尾，位于一行注明版本的内容之下，每项都带有 `config.example.env` 中解释它的注释，`npm run update` 会输出它们的名称。任何版本都不再读取的设置会留在原处：`npm run update` 会指出它，方便你删除这一行。

重启时，Docker 会给应用一分钟时间停止。应用用这段时间完成正在运行的后台任务，并保存它持有的数据。到这一分钟快结束时仍在运行的任务会被停止，队列会在几分钟后重新开始它。

新版本的数据库迁移会在应用启动时、开始响应之前运行。大多数迁移只需几秒钟。在大表上建立索引或等待锁的迁移可能需要很多分钟。Docker 给应用 20 分钟时间就绪，就绪后再启动 `ingress`、`probe-1` 和 `global-runner`。在此期间，`npm run doctor` 会指出正在运行的迁移，并附上应用的最后几行日志，应用的 `/status/ready` 会以 `503` 响应，并给出迁移的名称和开始时间。请让它运行完：重启应用会回滚该迁移，下次启动时会重新运行它。如果迁移耗时超过 20 分钟，`npm run update` 会以 `dependency failed to start` 停止，doctor 会指出仍在运行的是哪一个迁移。迁移完成后，运行 `npm start` 启动其余服务。

拉取之前，`npm run update` 会检查 Docker 存放镜像的磁盘是否有足够空间容纳新镜像：大约是现在运行的 OneUptime 镜像所占的空间，再加上供数据库使用的 2 GB。空间不足时，它会在做出任何改动之前停止，并说明需要释放多少空间；`ONEUPTIME_SKIP_DISK_CHECK=true npm run update` 则无论如何都会更新。新版本运行起来之后，它会删除没有任何容器使用的旧版本镜像，免得它们随着一次次更新占满磁盘。它只删除 OneUptime 的镜像和此安装运行过的镜像，绝不删除容器正在使用的镜像，也绝不删除卷。要保留它们，请运行 `npm run update -- --keep-old-images`，或在 `config.env` 中设置 `ONEUPTIME_KEEP_OLD_IMAGES=true`。`npm run cleanup` 在你每次运行时都会删除它们。

在做出任何更改之前，`npm run update` 会询问是否运行 `npm run backup`。如果设置了 Enterprise Edition 的备份并开启了计划备份，当新版本有数据库迁移要运行时，它会改为让正在运行的应用备份 PostgreSQL，并等待该备份完成：备份失败时，更新会因其错误而停止，不做任何更改。如果 `npm run backup` 已安排为每晚运行，而终端前没有人回答（例如在 cron 任务中），它会先运行 `npm run backup`，除非新版本没有要运行的迁移。`ONEUPTIME_SKIP_BACKUP=true npm run update` 完全不做备份，`SKIP_PRE_UPGRADE_BACKUP=true npm run update` 则不做 Enterprise Edition 的备份。

`npm run upgrade` 会完成所有这些工作，而且做得更多：当 `npm run doctor` 发现需要修复的问题时，它会在做出任何更改之前停止；它会在正在运行的版本仍提供服务时应用新版本的迁移，因此状态页会持续响应；之后它还会说明新出现和已消失的问题。请参阅[用一条命令升级](/docs/installation/upgrading#用一条命令升级)。

升级到新的主版本（例如从 13 到 14）可能需要更多操作：开始前请阅读 [升级 OneUptime](/docs/installation/upgrading)。

`config.env` 中的 `APP_TAG=release` 总是拉取 Community Edition 的最新版本。要固定在某个版本，请把 `APP_TAG` 设为该版本号，例如 `14.0.22`。对于 Enterprise Edition，标签是 `enterprise-release` 和 `enterprise-14.0.22`。

要改为跟随稳定通道，请设置 `APP_TAG=stable`（Enterprise Edition 为 `enterprise-stable`），然后运行 `npm run update`：这个文件夹随后会跟随 `stable` 分支，该分支保存的是已发布满一周且没有修复版本的最新版本。详情请参阅[发布通道](/docs/installation/upgrading#发布通道)。

要迁移到某个版本并停留在该版本，请运行 `ONEUPTIME_UPDATE_TO=18.3.0 npm run update`：它会检出该版本的文件并把 `APP_TAG` 设为该版本，使该版本的镜像与它自己的文件一起运行。当更新会跳过某个主版本时，`npm run update` 会在做出任何更改之前停止，并依次为每个主版本输出这条命令。

在无法访问互联网的服务器上，`npm run update` 会从 `air-gap.sh` 在一台能访问 GitHub 和 Docker Hub 的机器上保存的包中获取版本：`ONEUPTIME_UPDATE_BUNDLE=/path/to/oneuptime-air-gap-14.0.103 npm run update` 会检查该包、加载其中的镜像并把文件迁移到该版本，无需 `docker compose pull`。当 `npm run update` 无法访问 GitHub 且没有包时，它会说明这一点，不做任何更改。`config.env` 中的 `IMAGE_REGISTRY` 会从你自己的镜像仓库而不是 Docker Hub 拉取每个镜像。请参阅 [Docker Compose without internet access](/docs/installation/air-gapped#docker-compose)。

仍停留在某个默认值、而后续版本有意更改了该默认值的设置，并不是你自己设定的值：`npm run update` 会设置新的默认值；如果新的默认值会改变 OneUptime 的行为，它会说明改变了什么，如[默认值已更改的设置](/docs/installation/upgrading#默认值已更改的设置)所列。`config.env` 中的 `ONEUPTIME_KEEP_OLD_DEFAULTS` 会保留它所指定的设置。

在备份任何内容或拉取镜像之前，`npm run update` 会列出当前运行的版本与要迁移到的版本之间的破坏性变更，并使用各版本发行说明为它们给出的标题；在终端中，它会询问是否继续，如[版本之间的破坏性变更](/docs/installation/upgrading#版本之间的破坏性变更)所述。

### 将 PostgreSQL 升级到更新的主要版本

新安装运行 PostgreSQL 17：`npm start` 会在 PostgreSQL 首次启动之前，在 `config.env` 中设置 `POSTGRES_VERSION=17`。`config.env` 中没有 `POSTGRES_VERSION` 的安装（在此之前创建的每个安装都是如此）运行 PostgreSQL 15，它的生命周期将于 2027 年 11 月 11 日结束：OneUptime 健康状况会从该日期前六个月开始发出警告。PostgreSQL 无法在另一个主要版本生成的数据上启动，因此只换新镜像是不够的：数据要通过转储和恢复来迁移，这正是 `npm run upgrade-postgres` 所做的。请先备份，然后在 `oneuptime` 文件夹中运行它：

```bash
npm run backup
npm run upgrade-postgres
```

它会停止 OneUptime，用 PostgreSQL 15 把数据库转储到备份文件夹中，在新卷 `oneuptime_postgres-17` 上启动 PostgreSQL 17，把转储恢复到其中，并统计两边每个表的行数。行数一致时，它会在 `config.env` 中设置 `POSTGRES_VERSION=17` 和 `POSTGRES_VOLUME=postgres-17`，并在 PostgreSQL 17 上启动 OneUptime。某一步失败时，它会删除新卷，并在 PostgreSQL 15 和 `oneuptime_postgres` 卷上重新启动 OneUptime，你的数据仍像原来一样保存在其中。

- 它运行期间 OneUptime 处于停止状态，持续时间与转储和恢复所需的时间相同。
- 磁盘需要有足够的空间来存放转储和数据库的第二份副本。
- 在无法访问 Docker Hub 的服务器上，请先用 `docker load` 加载 `postgres:17` 镜像。
- 使用你自己的 PostgreSQL（`DATABASE_HOST`）时，它不做任何更改：请按照其提供商的说明升级你的 PostgreSQL。
- 独立快速开始没有 `npm run upgrade-postgres`：`compose.quickstart.yml` 运行 PostgreSQL 15。

`oneuptime_postgres` 卷和转储会保留。OneUptime 在 PostgreSQL 17 上正常运行后，请用 `docker volume rm oneuptime_postgres` 删除该卷。迁移之后，用 `npm run rollback` 或 `ONEUPTIME_UPDATE_TO` 回到 `POSTGRES_VERSION` 之前的版本时，会在不做任何更改的情况下停止：那个版本会在旧卷上启动 PostgreSQL 15，缺少此后写入的内容。

## 卸载 OneUptime

停止 OneUptime 并删除它的容器和网络：

```bash
npm run down
```

你的数据保留在 `oneuptime_postgres` 和 `oneuptime_clickhouse` 卷中，`oneuptime` 文件夹也会保留 `config.env` 和你的备份。如果还要删除数据：

```bash
sh Scripts/Install/WithConfig.sh docker compose down --volumes --remove-orphans
```

然后删除 `oneuptime` 文件夹。

> [!CAUTION]
> `--volumes` 会永久删除所有监视器、事件、用户和全部遥测数据。如果你可能还需要其中任何内容，请先备份。

运行 `npm run upgrade-postgres` 之后，PostgreSQL 的数据位于 `oneuptime_postgres-17` 卷中，`oneuptime_postgres` 会保留迁移之前的数据，直到你删除它。

## 运行独立快速开始

这些步骤适用于[独立快速开始](#独立快速开始无需克隆无需-nodejs)。请在存放 `compose.quickstart.yml` 的文件夹中运行它们。要停止它，运行 `docker compose -f compose.quickstart.yml down`：它的数据会留在它的卷中，除非你加上 `--volumes`，那会永久删除数据。

### 更新快速开始

先备份。然后把两个文件重新下载到同一个文件夹（你的 `.env` 仍在那里），拉取新镜像并启动它们：

```bash
curl -fsSLO https://oneuptime.com/compose.quickstart.yml -O https://oneuptime.com/compose.quickstart.seccomp.json
docker compose -f compose.quickstart.yml pull
docker compose -f compose.quickstart.yml up -d
```

每次都要重新下载文件：其中包含每个版本的设置及其默认值，新镜像需要它们。在升级到新的主版本之前，请阅读[升级](/docs/installation/upgrading)。

与 `npm run update` 一样，新版本的数据库迁移会在应用启动时运行：`up -d` 最多等待它们 20 分钟，并在应用就绪后启动 `ingress`、`probe-1` 和 `global-runner`。如果它以 `dependency failed to start` 停止，而 `docker compose -f compose.quickstart.yml logs app` 仍显示 `Still applying`，请让迁移运行完，然后再次运行 `docker compose -f compose.quickstart.yml up -d`。

### 备份快速开始

PostgreSQL 保存你配置的一切。快速开始把读取它所需的密钥保存在 `server-secrets` 和 `agent-secrets` 卷中：`ENCRYPTION_SECRET`（用于加密 OneUptime 存储的密码，例如你的 SMTP 服务器密码）、数据库密码和探测器的密钥。请把数据库和密钥连同你的 `.env` 一起备份：

```bash
docker compose -f compose.quickstart.yml exec -T postgres sh -c 'pg_dump -Fc -U "$POSTGRES_USER" "$POSTGRES_DB"' > oneuptime.dump
docker compose -f compose.quickstart.yml run --rm -T init-secrets tar -C /run -cf - oneuptime-secrets oneuptime-agent-secrets > oneuptime-secrets.tar
```

任何拿到 `oneuptime-secrets.tar` 的人都能读取转储中的内容：请把两者都保存在服务器之外、只有你能读取的地方。ClickHouse 中的遥测数据不在其中。每天备份一次（例如用 cron），然后在 Admin Dashboard 的服务器设置中确认 **此服务器已有备份**。

### 恢复快速开始

恢复到一个从未启动过的快速开始中：放在另一台服务器上的文件夹里，或本服务器上另一个名称的文件夹里，因为 Docker Compose 会按文件夹名称命名卷。像[独立快速开始](#独立快速开始无需克隆无需-nodejs)中那样把两个文件放进去，再放入你的 `.env`、`oneuptime.dump` 和 `oneuptime-secrets.tar`，然后运行：

```bash
docker compose -f compose.quickstart.yml run --rm -T init-secrets tar -C /run -xf - < oneuptime-secrets.tar
docker compose -f compose.quickstart.yml up -d postgres
docker compose -f compose.quickstart.yml exec -T postgres sh -c 'until pg_isready -q -h 127.0.0.1; do sleep 1; done; pg_restore -U "$POSTGRES_USER" -d "$POSTGRES_DB" --no-owner --no-acl --exit-on-error' < oneuptime.dump
docker compose -f compose.quickstart.yml up -d
```

密钥会在 PostgreSQL 创建之前放回，因此 PostgreSQL 会用旧的数据库密码创建，OneUptime 也能读取旧服务器加密的内容，包括你的 SMTP 密码。备份可以恢复到创建它的 OneUptime 版本或更新的版本上。要恢复到已经启动过的快速开始中，请先用 `docker compose -f compose.quickstart.yml down --volumes` 删除它的数据。

## 检查你的安装

遇到问题时，在 `oneuptime` 文件夹中运行 doctor：

```bash
npm run doctor
```

它会列出出错的地方，最严重的排在最前，每行都附有确切的修复方法，最后显示 **Everything looks right.** 或需要修复的问题数量。它会检查每个容器，并显示未运行容器日志的最后几行，还会检查 `config.env`、`HOST` 能否到达这台服务器、前面的代理是否传递了主机名和 `X-Forwarded-Proto`、`PROVISION_SSL` 开启时的证书以及可用磁盘空间。它还会询问 OneUptime 对自身的了解：PostgreSQL、ClickHouse 和 Valkey、迁移、队列、过去一天中已接收后又丢失的遥测数据以及没有在接收的时段、因队列中等待的数据过多而正在拒绝的遥测数据、PostgreSQL、ClickHouse 和 Valkey 的时钟是否与它自己的一致、版本，以及服务器的设置步骤，例如电子邮件和探测器。OneUptime 无法运行的检查绝不会被算作通过：自身读取失败的检查（例如查询超时）会标记为 ! 并说明原因；只要有任何检查无法运行，doctor 最后就会说明服务器的检查中有多少项没有发现问题、有多少项无法运行，而绝不会显示 **Everything looks right.** 每项这样的检查只有几秒钟，因此 OneUptime 会在 doctor 等待的 10 秒内响应：接受连接但未能及时响应的数据库会标记为 ✗（太慢），超时的检查会标记为 !（无法运行）。当 OneUptime 完全不响应 doctor 时（例如某个数据库挂起），也会标记为 ✗，并附上查看应用日志的命令。标记为 • 的行是值得了解的信息，并非故障，也不计入数量：这台服务器上关闭了哪些产品、是在哪里设置的，以及因所需的数据库没有响应而无法运行的检查。如果 `SERVER_PRODUCTS` 中有 OneUptime 不认识的名称，会标记为 ! 提醒你查看。`npm start` 结束时也会做同样的检查，只列出需要处理的问题。doctor 还会在 Docker 不随开机启动（这样 OneUptime 在服务器重启后不会重新运行）时发出警告，并在无法判断的服务器上标记 •。

当启动失败时（因为 Docker Compose 无法启动某个容器，或 OneUptime 没有及时响应），`npm start` 会在停止之前运行 doctor：屏幕上最后显示的就是出错的地方以及修复方法。它仍会以错误结束，因此运行 `npm start` 的脚本也会停止。`npm run update` 以 `npm start` 结束，所以更新时也是如此。

当 OneUptime 未就绪时，doctor 会在应用的容器内部询问应用对自身的了解，因此答案不依赖于 ingress。当应用没有运行时，它会改为从每个数据库自己的容器中检查该数据库：PostgreSQL 是否接受 `config.env` 中的 `DATABASE_PASSWORD`，如果不接受，原因是什么；Valkey 是否响应以及它有多满；ClickHouse 是否响应。

可用磁盘空间会在 Docker 存放镜像的位置检查，也会从每个数据库的容器内部、在其卷所在的磁盘上检查，因此位于另一块磁盘上的卷和 Docker Desktop 的虚拟机也会被检查。磁盘快满时，修复方法是 `npm run cleanup`，它会删除没有任何容器使用的旧版本 OneUptime 镜像，绝不删除卷。

现在正在运行的服务可能在夜里停止后又重新启动过。当某个容器在过去 24 小时内重启过时，doctor 会说明它重启了多少次、上次是什么时候启动的、上一次运行是怎样结束的，并附上它在结束前一分钟内输出的日志行。如果它是因内存耗尽而被终止的，doctor 会指出 `config.env` 中决定其内存大小的设置。使用超过其容器内存上限 90% 的服务也值得一看，以免它被终止。

OneUptime 自己的服务（应用、探测器、Runner 和 ingress）都应该运行同一个版本。如果不是这样，例如某个探测器还停留在 `npm run pull` 之前的镜像上，或者 `docker-compose.override.yml` 给某个服务指定了它自己的镜像，doctor 会列出每个服务运行的镜像、版本和镜像 ID，并说明 `npm start` 能否纠正它们。当 Docker Compose 会用与当前运行的不同的镜像启动其中某个服务时，它也会指出这一点：例如它启动后又拉取了新镜像，或 `config.env` 中的 `APP_TAG` 不同。

如需同时查看每个服务最近的错误（每条都标明服务名称）：

```bash
npm run doctor -- --logs
```

它会显示最近一小时的错误，每条都附有时间。要查看更早的内容，请加上时间范围，例如 `--since 6h` 或 `--since 2d`，或者一个日期，例如 `--since 2026-12-01`。OneUptime 中给出参考编号的错误消息会指出查找它的命令，并已填好该参考编号。该命令会输出提到该参考编号的每一行，以及其服务在它前后记录的日志行，除非 `--since` 另有指定，否则范围为最近 24 小时：

```bash
npm run doctor -- --logs --reference 1a2b3c4d
```

要让 doctor 进行它能安全完成的修复，请加上 `--fix` 运行它：

```bash
npm run doctor -- --fix
```

它首先像 `npm start` 那样修复 `config.env`：仍为 `config.example.env` 中占位值的密钥或数据存储密码会得到各自的随机值。它把旧文件保留为 `config.env.bak-<date>-<time>`，并且要么完整写入新文件，要么完全不写，因此磁盘已满时也绝不会留下写了一半的文件。检查完成后，它会列出它能进行的其他每项修复及其命令，只有在你回答“是”时才会执行：

- 启动已停止或没有容器的服务；
- 重新创建使用了它在 `config.env` 中更改的值的服务；
- 当自带的探测器调用的端口不是 ingress 发布的端口时，把它们指向 ingress；
- 磁盘快满时，删除没有任何容器使用的旧版本 OneUptime 镜像。

在脚本中，`npm run doctor -- --fix --yes` 会不经询问执行所有修复。`--fix` 绝不会更改 `DATABASE_PASSWORD`、`ENCRYPTION_SECRET`、`ONEUPTIME_SECRET`、`HOST`、`PROVISION_SSL` 或 `SERVER_PRODUCTS`，绝不会删除卷或任何数据，绝不会运行、跳过或撤销迁移，绝不会把 OneUptime 降到旧版本，也绝不会切换到低内存配置档或从中切换出来。对于这些情况，它会说明该怎么做。

当有标记为 ✗ 的问题需要修复时，它以退出码 `1` 结束，因此可以在脚本中运行。Admin Dashboard 会在 **OneUptime 健康状况** 页面顶部显示 OneUptime 对自身的了解，在 Kubernetes 上则由 `HelmChart/Public/diagnose.sh` 输出，它还会检查用户打开的地址及其证书。OneUptime 写入日志的每一行都以写入时间（UTC）和级别开头。在响应请求时写入的行还带有该请求的参考编号，也就是错误消息向请求失败的人显示的那个编号：在日志中搜索它，就能找到该请求的每一行。

### 从脚本中读取

为了供脚本、定时检查或支持工单使用，doctor 可以把它的运行结果输出为一个 JSON 文档，退出码与不加该选项时相同：

```bash
npm run --silent doctor -- --json
```

`--silent` 让输出中不包含 npm 自己的开头几行。该文档遵循 `oneuptime` 文件夹中的 `Scripts/Install/DoctorReport.schema.json`：

| 字段 | 内容 |
| --- | --- |
| `schemaVersion` | `1`。 |
| `tool` | `npm-run-doctor`；Kubernetes 上的 `diagnose.sh` 为 `diagnose-sh`；独立快速开始的 doctor 为 `quickstart-doctor`。 |
| `version` | OneUptime 报告的它所运行的版本；它没有响应时为 `null`。 |
| `checkedAt` | doctor 运行的时间（UTC）。 |
| `target` | 它检查的对象：`kind`（`docker-compose`、`docker-compose-quickstart` 或 `kubernetes`），以及文件夹和 `HOST`，或者上下文、命名空间、release 和主机。 |
| `findings` | 每个发现：它的 `id`、`level`（`fix`、`warn`、`note` 或 `ok`）、`source`（`server` 表示 OneUptime 对自身的发现，`host` 表示 doctor 自己的检查）、`component`、`title`、`fix`（或 `null`）以及 `details`。 |
| `skipped` | 每个无法运行的检查及其原因：它的 `id`、`source`、`component`、`title` 和 `fix`。 |
| `summary` | doctor 最后输出的那一行。 |
| `exitCode` | `0`、`1` 或 `2`：它的退出码。 |

每个发现的 `id`（例如 `disk-low` 或 `setup-email`）在各版本之间保持不变，无论它的文字怎么说，因此请按它匹配，而绝不要按 `title` 匹配。OneUptime 自己的发现保留 OneUptime 给它们的 id。只要 `schemaVersion` 为 `1`，就可能新增字段和 id，但不会重命名或删除任何字段和 id。

对于只应在出现问题时发送邮件的 cron 任务：

```bash
npm run --silent doctor -- --quiet
```

一切正常时它什么也不输出，否则输出需要处理的问题，最严重的排在最前，每项都附有修复方法。`--fix` 不能与 `--json` 或 `--quiet` 一起运行，因为它在每次修复之前都会询问；`--bundle` 也不能，它的归档中包含这两个选项不输出的报告。在 Kubernetes 上，`diagnose.sh --json` 和 `diagnose.sh --quiet` 的作用相同；在独立快速开始上，它的 doctor 也是如此，要加上 `-T`，让 Docker Compose 不给它分配终端：`docker compose -f compose.quickstart.yml run --rm -T doctor --json`。

## 从外部监控 OneUptime

当 OneUptime 的邮件、探测器或数据库出现故障时，它会通知它的主管理员，但这些通知来自它的内部。当服务器停止，或者 PostgreSQL、Valkey 或后台工作进程停止时，它内部的任何东西都无法通知任何人。因此也请从别处监控它：从 OneUptime Cloud、从另一个 OneUptime，或从任何运行时间监控服务。

### 发送心跳

心跳是 OneUptime 在运行良好时每分钟发送一次的请求：PostgreSQL、ClickHouse 和 Valkey 都有响应，并且有服务器在处理它的后台任务。其中任何一项停止时，请求也会停止，监控这些请求的人就会收到通知。

1. 在 OneUptime Cloud 或另一个 OneUptime 上，[创建一个入站请求监视器](/docs/monitor/incoming-request-monitor#创建入站请求监视器)，让它在没有请求到达时变为离线，如[在 ping 停止时发出警报](/docs/monitor/incoming-request-monitor#10-分钟内没有心跳则标记为离线死人开关)中所述。复制它的心跳 URL。
2. 把该 URL 写入 `config.env`：

   ```bash title="config.env"
   SELF_HEARTBEAT_URL=https://oneuptime.com/heartbeat/YOUR_SECRET_KEY
   ```

3. 运行 `npm start`。

在独立快速开始上，把同一行写入 `compose.quickstart.yml` 旁边的 `.env` 文件，然后再次运行 `docker compose -f compose.quickstart.yml up -d`。

每个请求都是一个 POST，内容只有服务器运行的 OneUptime 版本，别无其他。Admin Dashboard 中 **OneUptime 健康状况** 的顶部会显示上一个请求的发送时间以及该 URL 的响应。`SELF_HEARTBEAT_URL` 为空时，OneUptime 不发送任何请求。

这些请求不携带密钥标头，因此请在没有[要求每个请求都携带密钥](/docs/monitor/incoming-request-monitor#要求每个请求都携带密钥)的项目中创建该监视器：要求密钥的项目会以 `401` 响应它们。

### 检查它的地址

当 **OneUptime 健康状况** 上没有需要修复的问题时，`https://<HOST>/status/health` 以 `200` 响应；有问题需要修复，或 OneUptime 无法判断时，以 `503` 响应。它无需登录，因此只会返回 `ok`、`degraded` 或 `unknown`。请把一个 HTTP 监视器指向它。要一次监控一个部分：

| 地址 | 以 `200` 响应的条件 |
| --- | --- |
| `/status/health` | **OneUptime 健康状况** 上没有需要修复的问题。 |
| `/status/ready` | 应用已就绪，并能访问 PostgreSQL 和 Valkey。 |
| `/status/database` | PostgreSQL 有响应。 |
| `/status/global-cache` | Valkey 有响应。 |
| `/status/analytics-database` | ClickHouse 有响应。 |

地址只有在服务器响应时才会响应：当整台服务器宕机时，只有心跳的沉默能说明这一点。请两者都用。

OneUptime 的后台任务每 5 分钟检查一次它对自身的观察，并把发现保留 90 天。**OneUptime 健康状况** 显示最近一次检查，以及每个问题从何时开始存在、过去 24 小时内哪些问题已消除；它的“历史记录”页面显示过去 30 天：每个问题何时开始、何时消除，以及每天没有发现需要修复的问题的检查所占的比例。“历史记录”页面还会显示服务器上发生的变化：每个启动的 `app` 或 `worker` 进程及其运行的版本、每次版本变更、每次迁移运行，以及每次保存服务器设置（包括设置的名称和保存者，但绝不包括它们的值）。在版本变更、设置变更或迁移运行之后 2 小时内开始的问题会与之一起显示。如果最近一次检查已超过 15 分钟，两个页面都会指出这一点：请检查 `app` 服务（或扩展覆盖配置的 `worker` 服务）是否在运行。页面上的“重新检查”、`npm run doctor` 和 `diagnose.sh` 始终会立即检查。

应用启动时会等待 PostgreSQL、Valkey 和 ClickHouse，直到每一个都有响应，而不是重启。每次重试时，它的日志都会说明在等哪一个、原因以及要检查什么。doctor 也会显示同样的原因：

```text
Waiting for Valkey at valkey:6379: authentication failed (WRONGPASS). Check VALKEY_PASSWORD in config.env (Helm: valkey.auth.password, or externalValkey.password or its existingSecret). Trying again in 20 s.
```

修复该行指出的问题，然后运行 `npm start`。如果希望应用在一段时间后停止，请在 `config.env` 中把 `DATASTORE_BOOT_WAIT_TIMEOUT_MS` 设为该时长（毫秒）。

应用代码没有捕获的错误会让应用停止，然后 Docker 会重新启动它：应用无法知道这个错误留下了哪些做了一半的事。停止之前，应用最多用 10 秒完成它能完成的工作。这时它的日志中有一行以 `Uncaught exception` 开头，并说明错误发生在代码的哪里。`npm run doctor -- --logs` 也会显示这一行。如果希望应用在这类错误之后继续运行，请在 `config.env` 中设置 `EXIT_ON_UNCAUGHT_EXCEPTION=false`。

## 故障排除

先运行 `npm run doctor`：它会指出下面大多数问题，并给出修复方法。

当你寻求帮助时（在 GitHub issue 中或在 [oneuptime.com/support](https://oneuptime.com/support)），请附上 `npm run doctor -- --bundle` 在 `oneuptime` 文件夹中写入的那一个归档文件 `oneuptime-support-<host>-<UTC time>.tar.gz`。其中包含 doctor 的输出、`docker compose ps`、`docker inspect` 给出的每个容器的状态、每个服务日志的最后 1,000 行、每个密钥的值都被替换为 `[redacted]` 的 `config.env`，以及 OneUptime、Docker 和各镜像的版本；当 OneUptime 有响应时，还包括它自己的支持包和检查结果。即使 OneUptime 宕机，也会写入该归档；只有你能读取它，它也不会被发送到任何地方：由你自己附上。日志中仍可能出现你的用户的名称以及他们监控的内容，因此分享之前请先阅读一遍。

:::details npm start 在启动 OneUptime 之前停止
`npm start` 会先检查服务器，遇到任何会让 OneUptime 无法工作的问题都会停下来：缺少 Docker 或其 Compose 插件、Docker 未运行或你的用户无权使用、某个端口被其他程序占用，或者 `HOST` 是任何浏览器都打不开的地址。每一行标有 ✗ 的内容都说明了要改什么。改好后再次运行 `npm start`。如果某项检查对你的服务器判断有误，可以跳过检查启动：

```bash
ONEUPTIME_SKIP_PREFLIGHT=true npm start
```
:::

:::details 运行 npm start 时 Docker 提示 "permission denied"
你的用户无法访问 Docker 守护进程。把该用户加入 `docker` 组，然后注销并重新登录：

```bash
sudo usermod -aG docker $USER
```
:::

:::details ingress 无法启动，因为端口 80 或 443 已被占用
服务器上的另一个程序（通常是 Web 服务器）占用了该端口。`npm start` 会在启动任何内容之前检查端口，如果占用端口的是 Docker 运行的容器，还会给出它的名称。停止该程序，或者把 ingress 移到其他端口，并按 [使用你自己的反向代理](#使用你自己的反向代理) 中的说明把该程序放在 OneUptime 前面。
:::

:::details npm start 以 "Maximum retries reached" 结束
以这种方式结束时，`npm start` 会运行 doctor，并在该消息下方输出它的发现：未就绪的服务、它日志的最后几行以及修复方法。要再次运行它，请在 `oneuptime` 文件夹中执行：

```bash
npm run doctor
```

`npm start` 末尾的检查在 OneUptime 响应之前就放弃了。首次启动时要下载镜像和创建数据库，耗时可能超过检查的等待时间。升级时也可能如此，因为要运行数据库迁移：应用的日志会说明正在运行哪个迁移，在某个迁移运行很久时每 30 秒说明一次，并说明它是否在等待锁。请让它运行完，因为重启 OneUptime 会回滚正在进行的迁移，下次启动时会重新运行它。查看正在运行的内容并阅读日志：

```bash
npm run ps
npm run logs
```

所有容器都运行后，用 `npm run status-check` 再次运行检查。它会在 `ONEUPTIME_HTTP_PORT` 发布 ingress 的地址和端口（例如 `127.0.0.1:8080`）上，像服务器上的浏览器那样用主机名 `localhost` 检查 ingress。如果 `PROVISION_SSL=true`，它还会在 `STATUS_PAGE_HTTPS_PORT` 发布 ingress 的地方，通过 HTTPS 检查 `HOST`。
:::

:::details 浏览器显示 "此地址未设置 OneUptime"
你是用 `HOST` 以外的地址打开 OneUptime 的，例如在 `HOST` 仍为 `localhost` 时使用了服务器的 IP 地址。页面会显示与你打开的地址对应的 `HOST` 行，并提供复制按钮：把这一行写入 `config.env`，然后运行 `npm start`。如果你打开的就是 `HOST` 中的地址，而页面提示你的代理没有传递该地址，请让代理原样传递浏览器请求的主机名：Caddy 默认就会这样做，Nginx 要用 `proxy_set_header Host $host;`，Apache 要用 `ProxyPreserveHost On`。
:::

:::details 部分页面能加载，但实时更新或上传失败
请通过 `HOST` 中的地址打开 OneUptime。ingress 按主机名路由请求：只有 `HOST` 和 `localhost` 能访问整个应用，其他任何名称（例如服务器的 IP 地址）都会被当作状态页面的域名。把 `HOST` 设为人们实际使用的名称，然后运行 `npm start`。
:::

:::details 注册或登录失败，显示 "Page not found"
注册页面能加载，但注册失败并显示 `Page not found - /identity/signup`，登录失败并显示 `Page not found - /identity/login`。请求以 `HOST` 以外的主机名到达 OneUptime，所以 ingress 把它当作状态页面的自定义域名来路由，而那里不提供 OneUptime 自身的注册和登录。请检查以下两项：

- `HOST` 是人们打开的地址；如果使用端口，就带上端口，例如 `oneuptime.example.com:8080`。修改后运行 `npm start`。
- OneUptime 前面的代理原样传递浏览器请求的主机名。Caddy 默认就会这样做，Nginx 要用 `proxy_set_header Host $host;`（见[使用你自己的反向代理](#使用你自己的反向代理)），Apache 要用 `ProxyPreserveHost On`。
:::

:::details 设置 PROVISION_SSL 后浏览器对证书发出警告
在 Let's Encrypt 签发证书之前，ingress 会提供一张临时的自签名证书。如果警告持续超过几分钟，请检查：

- `HOST` 是域名，而不是 IP 地址或 `localhost`。
- 域名的 DNS 记录指向这台服务器。
- 端口 80 可从互联网访问，以便 Let's Encrypt 验证该域名。

当申请失败时，应用会记录一条以 `CoreSSL:EnsurePrimaryHostCertificate` 开头的错误，同一行后面跟着 Let's Encrypt 自己给出的原因以及处理方法：

```bash
sh Scripts/Install/WithConfig.sh docker compose logs app | grep -A 5 CoreSSL
```
:::

:::details 移动 ingress 端口后，内置探测器显示已断开
Admin Dashboard 在 **设置 > 所有项目共享 > 全局探测器** 下列出该探测器。它通过 `GLOBAL_PROBE_1_ONEUPTIME_URL` 访问 OneUptime，默认值为 `http://localhost`（端口 80）。只要它指向 `localhost`，`npm start` 就会把它改到 ingress 的端口。如果你把它设成了其他地址，或者是用 Docker CLI 启动的 OneUptime，请把它设为 ingress 的新端口，例如 `http://localhost:8080`，然后重启 OneUptime。
:::

:::details OneUptime 健康状况显示 PostgreSQL 查询在等待锁
**OneUptime 健康状况** 会统计等待锁超过 30 秒的查询，并指出持有该锁的会话：它的进程 ID、应用、用户、地址和状态，例如 `pid 4123 (psql, postgres@10.0.0.5, idle in transaction)`。五个这样的等待需要修复，等待超过 5 分钟的等待值得一看。等待 OneUptime 自己的咨询锁绝不计入：一个副本在另一个副本运行迁移时会等待这种锁，受项目限制约束的写入也会有意轮流进行。

常见原因是某个会话停留在事务中，例如在 `BEGIN` 之后一直开着的 `psql`。请用该发现指出的进程 ID 结束它。它未完成的事务会被回滚：

```bash
echo "SELECT pg_terminate_backend(4123);" | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T postgres psql -U "$DATABASE_USERNAME" -d "$DATABASE_NAME"'
```

绝不要结束正在运行迁移的会话：当持有锁的会话正在运行 OneUptime 的某个迁移时，该发现会指出这一点，迁移完成后查询会继续进行。
:::

:::details OneUptime 健康状况显示某个 PostgreSQL 事务已打开数小时
OneUptime 自己的会话无法长时间保持事务打开。但它的数据库的其他客户端可以：在 `BEGIN` 之后一直开着的 `psql`、长时间运行的 `pg_dump`、报表工具、没有人提交的预备事务，或者其备库或消费者已经落后的复制槽。vacuum 无法删除这种事务仍可能看到的行，因此表及其索引会不断增长，查询也会变慢。

**OneUptime 健康状况** 会指出保持事务打开超过一小时的对象：会话（附进程 ID、应用、用户、地址和状态）、预备事务（附其 gid）或复制槽。超过 6 小时，或者它使 vacuum 落后超过 1 亿个事务 ID 时，就需要修复。备份或恢复（例如 `npm run backup` 的 `pg_dump`）会被注明：除非它卡住了，否则请让它运行完。绝不要结束正在运行 OneUptime 迁移的会话。

请用该发现指出的进程 ID 结束会话。它未完成的事务会被回滚：

```bash
echo "SELECT pg_terminate_backend(4123);" | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T postgres psql -U "$DATABASE_USERNAME" -d "$DATABASE_NAME"'
```

OneUptime 健康状况还会指出死行超过一百万、且超过其活行五分之一、而 vacuum 已经一天没有清理的表。在没有任何东西阻碍 vacuum 之后，对该发现指出的表执行 vacuum：

```bash
echo 'VACUUM (VERBOSE, ANALYZE) public."MonitorProbe";' | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T postgres psql -U "$DATABASE_USERNAME" -d "$DATABASE_NAME"'
```

如果再次发生，请检查 PostgreSQL 和该表的 autovacuum 是否已开启。
:::

:::details OneUptime 健康状况显示 PostgreSQL、ClickHouse 或 Valkey 没有响应
**OneUptime 健康状况** 会说明原因，并附上错误的第一行：连接被拒绝、主机名无法解析、TLS 失败、认证失败、数据库不存在、数据存储的客户端数已达到上限、它仍在启动，或者它无法写入磁盘。修复方法会指出 `config.env` 中需要更改的设置（例如 PostgreSQL 密码错误时的 `DATABASE_PASSWORD`），然后运行 `npm start`。错误中的密码或连接字符串绝不会显示出来。

PostgreSQL 可能有响应，而 OneUptime 的查询却失败：OneUptime 自己连接池中的每个连接都被缓慢或被阻塞的查询占用，因此每个查询都在等待连接并失败。这时 OneUptime 健康状况会在连接池之外打开一个自己的连接，并指出 PostgreSQL 有响应但连接池已满。它的 PostgreSQL 锁等待和长事务会指出碍事的会话：请先结束这些会话。在检查开始和结束时都已满、并有查询在等待的连接池，即使其查询仍能通过，也值得一看。

每个容器的连接池包含 `DATABASE_MAX_OPEN_CONNECTIONS` 个连接，默认 50 个。如果 OneUptime 需要更多，请在 `config.env` 中调高它，但不超过 PostgreSQL 的 `max_connections`（`POSTGRES_MAX_CONNECTIONS`，默认 500），并为每个容器的连接池留出余量，然后运行 `npm start`。
:::

:::details PostgreSQL 的磁盘快满了
自带的 PostgreSQL 把数据保存在 `postgres` 卷中，位于服务器自己的磁盘上，ClickHouse 磁盘检查已经在监视这块磁盘。当 PostgreSQL 有自己的磁盘时，请在 `config.env` 中把 `POSTGRES_VOLUME_SIZE_BYTES` 设为该磁盘的大小（`500G`、`500Gi` 或字节数），然后运行 `npm start`：之后 **OneUptime 健康状况** 会说明它的使用程度（计入每个数据库和 WAL），使用率达到 80% 时值得一看，达到 90% 时需要修复，**健康状况 > 容量** 也会向主管理员发送邮件。扩大磁盘后请重新设置它。

没有任何东西使用的复制槽（例如已移除的备库，或已停止的备份或变更数据捕获工具）会保留自它上次被使用以来的每个 WAL 段。OneUptime 健康状况会指出保留超过 1 GB 的复制槽，并给出删除它的命令。只有在不再有任何东西需要它时才删除它：

```bash
echo "SELECT pg_drop_replication_slot('old_standby');" | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T postgres psql -U "$DATABASE_USERNAME" -d "$DATABASE_NAME"'
```

当 PostgreSQL 因磁盘已满而拒绝写入时，无论是否设置了大小，OneUptime 健康状况都会在最后一次拒绝之后的 10 分钟内指出这一点；一旦 PostgreSQL 不再响应，它会说明是磁盘让 PostgreSQL 停止了。
:::

:::details 你需要某个服务的 DEBUG 日志行
在 Admin Dashboard 中，打开 **OneUptime 健康状况 > 诊断日志**，提高某个服务的日志级别：应用、worker（连同 critical worker）、telemetry writer、全局探测器或全局 Runner。选择一个级别和持续时间：15 分钟、1 小时或 4 小时。不会重启任何东西，因此你正在调试的问题会保持原样。应用、worker 和 telemetry writer 会在 10 秒内以该级别记录日志；自带的探测器和全局 Runner 会从下一次签到开始（一分钟之内）这样做。时间到了，或者你选择 **立即恢复为 LOG_LEVEL** 时，每个服务都会自行回到 `LOG_LEVEL`。**实例日志** 会记录谁提高了哪个级别，以及何时恢复。DEBUG 行可能包含敏感数据，因此只在需要的时间内提高级别。

要让某个服务保持在它自己的级别，请在 `config.env` 中设置它的变量，然后运行 `npm start`：`APP_LOG_LEVEL`、`GLOBAL_PROBE_1_LOG_LEVEL`、`GLOBAL_PROBE_2_LOG_LEVEL` 或 `GLOBAL_RUNNER_LOG_LEVEL`，使用 `docker-compose.scale.yml` 时还有 `WORKER_LOG_LEVEL`、`CRITICAL_WORKER_LOG_LEVEL` 和 `TELEMETRY_WRITER_LOG_LEVEL`。为空时，每个变量都跟随 `LOG_LEVEL`。
:::

:::details 错误消息给出了参考编号
参考编号（例如 `1a2b3c4d`）是失败请求的 ID 的开头部分，OneUptime 对该请求的响应会在 `X-Request-Id` 标头中给出完整的 ID。ingress 和应用都会在该请求的日志行中写入这个 ID：ingress 写在访问日志行的末尾，形式为 `req=` 加上 ID；应用写在响应期间所写的每一行的时间和级别之后，形式为 `[ref 1a2b3c4d]`。应用会把错误连同其堆栈写在单独一行中，并注明参考编号，因此在两份日志中搜索该参考编号，就能看到什么失败了以及在哪里失败：

```bash
sh Scripts/Install/WithConfig.sh docker compose logs app ingress | grep -i -A 20 1a2b3c4d
```

使用 `LOG_FORMAT=json` 时，应用的每一行都会在 `reference` 字段中包含参考编号，在 `requestId` 中包含完整的 ID。

OneUptime 前面的代理可以在 `X-Request-Id` 中发送它自己的 ID，使它的日志指向同一个请求。OneUptime 会保留以八个十六进制数字开头、后面最多跟 120 个字母、数字、点、短横线、下划线或冒号的 ID（例如 UUID），并把其他任何 ID 替换为它自己生成的 ID。
:::

## 后续步骤

:::cards
- [完成服务器设置](/docs/installation/self-hosting-guide#完成服务器设置): 先是邮件，然后是短信和电话，每一项都带测试。
- [快速开始](/docs/introduction/quickstart): 你的第一个监视器、第一个值班策略和第一个状态页。
- [升级 OneUptime](/docs/installation/upgrading): 每个主版本需要你做的事。
- [自托管架构](/docs/self-hosted/architecture): 各组件如何协同工作。
:::
