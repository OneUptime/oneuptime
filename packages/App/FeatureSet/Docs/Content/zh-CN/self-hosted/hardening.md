# 加固指南

为受监管或离线隔离的网络加固自托管的 OneUptime：以容器所需的最小权限运行它们，让流量留在你的边界之内，并开启安全审查要求的控制措施。每一节都会指出实现它的设置。

OneUptime 没有 DISA STIG。本指南遵循 STIG 和 SRG 审查通常对 Kubernetes 上的应用提出的要求，并指出哪些要求由你的平台而不是 OneUptime 满足。你的授权需要什么，由你的评估人员决定。

:::cards
- [最小权限](#以最小权限运行容器): 每个容器能做什么，以及哪些容器能做得更多及其原因。
- [网络](#让流量留在你的边界之内): 不自行向外连接，以及网络策略。
- [身份](#控制谁可以登录): 所有人使用单点登录、双因素身份验证、会话限制。
- [FIPS 140](#加密与-fips-140): OneUptime 的镜像使用什么，以及经过验证的模块应放在哪里。
:::

## 以最小权限运行容器

Helm chart 只给每个容器它所需要的权限，你无需进行任何设置。OneUptime 的服务以 UID 1000 运行，入口网关以 nginx 自己的用户运行，探测器以 UID 65532 运行。它们都不以 root 运行，运行时不会获得更多权限，也不持有 Kubernetes API 的令牌。它们在 `RuntimeDefault` seccomp 配置文件下运行，并且无法写入自己的根文件系统。

有些容器有意保留更多权限：

| 容器 | 保留的权限 | 原因 |
| --- | --- | --- |
| PostgreSQL 和 ClickHouse | 以 root 启动，然后切换到自己的用户。 | 为了把安装中已有的数据交给该用户。 |
| 探测器 | `NET_RAW` 和 `NET_BIND_SERVICE` 能力 | 为了发送 ping，以及在 1024 以下的端口上接收数据。 |
| 全局 Runner | 切换用户的权限 | 为了让每个步骤以各自的用户运行。 |

如果还要拿走这些权限（强制执行 Pod Security `restricted` 的命名空间就有此要求），只需设置一个值。此时每个步骤都以 Runner 自己的用户运行：

```yaml title="values.yaml"
platform:
  preset: restricted
```

在 OpenShift 上设置 `openshift`，在 GKE Autopilot 上设置 `gke-autopilot`。[每个容器能做什么](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/configuration.md#what-each-container-may-do)列出了每个容器及其用户。你在某个服务自己的 `podSecurityContext` 或 `containerSecurityContext` 中设置的值优先于 chart 的值。

chart 有意不设置 CPU 限制。达到限制的容器会在每十分之一秒的剩余时间内被暂停，即使节点空闲也是如此，它正在响应的所有请求都要等待。如果你的某项策略要求限制，请设置 `<service>.resources.limits.cpu`。

## 让流量留在你的边界之内

- **不自行向外连接。** 使用[离线（气隙）安装](/docs/installation/air-gapped#从你的镜像仓库安装)中的 values 后，在有人设置集成之前，OneUptime 不会建立任何连出你网络的连接。[从你的网络向外的连接](/docs/self-hosted/architecture#从你的网络向外的连接)列出了每一个连接。
- **网络策略。** chart 不创建任何 `NetworkPolicy`。请自己编写：只允许流量进入入口网关，允许各服务互相访问以及访问数据库和你的 DNS，并拒绝其他所有出站流量。然后为你设置的每个集成放行出站流量，例如你的邮件服务器。
- **私有地址。** 决定监视器、Webhook 和工作流可以访问你网络内的哪些地址。请参阅[私有网络访问](/docs/self-hosted/private-network-access)。
- Air-gapped malware scanning: when using bundled ClamAV (`clamav.enabled: true` or `COMPOSE_PROFILES=clamav`), set `clamav.privateMirror` (`CLAMAV_PRIVATE_MIRROR`) to an internal CVD signature mirror (with `ssl.trustedCaBundle` or `TRUSTED_CA_CERTIFICATES_FILE` for internal-CA HTTPS mirrors), or set `clamav.disableFreshclam: true` (`CLAMAV_DISABLE_FRESHCLAM=true`) with preloaded signatures in `clamav.existingSignaturesPvc` so ClamAV never connects to `database.clamav.net`.

## 加密传输中的流量

- 在你的负载均衡器或 Ingress 上，用来自你自己的证书颁发机构的证书终止安装地址的 TLS。只有在你开启 `ssl.provision` 时，安装才会向 Let's Encrypt 申请证书。
- 保持 `ssl.skipVerification` 关闭。它会关闭安装发出的每个调用的证书检查；请改用 `ssl.trustedCaBundle` 信任你的内部证书颁发机构。请参阅[信任你自己的证书颁发机构](/docs/self-hosted/private-network-access#信任你自己的证书颁发机构)。
- 为每个使用自有域名的状态页上传证书：没有证书时，安装会向 Let's Encrypt 申请。请参阅[状态页证书](/docs/status-pages/branding-and-domains#ssl-证书)。

## 应对访问高峰

状态页的访问高峰出现在出故障的时候，而这时应用也最忙。入口网关会替应用分担这些负载：

- **状态页微缓存。** 对于向所有人开放的状态页，网关会在应用允许的秒数内保存应用的应答，由自己应答接下来的访问者，并在应用重启或出错时继续提供它。对于私有页面、受密码或单点登录保护的页面、设有 IP 允许列表的页面，以及带 `Authorization` 标头的请求，它不保存任何内容。唯一的例外是页面的嵌入式状态徽章，任何拥有其链接的人都可以查看：你关闭的徽章，或重新生成了令牌的徽章，仍会在旧链接上显示最多 3 分钟。它默认开启：在 `config.env` 中设置 `NGINX_STATUS_PAGE_PROXY_CACHE=false`，或在 Helm chart 中设置 `nginx.statusPageProxyCache.enabled: false`，即可关闭它。
- **页面自身的文件。** 网关还会保存 OneUptime 页面中名称随内容变化的脚本、样式表和字体，应用允许任何人把它们保存一年，因此访问高峰中的首次访问会从网关加载它们，即使应用正在重启也是如此。
- **按访问者地址限速。** `config.env` 中的 `NGINX_EDGE_RATE_LIMIT=true`，或 Helm chart 中的 `nginx.edgeRateLimit.enabled: true`，会把每个访问者地址在公开状态页和仪表板 API 上的请求限制为每秒 60 个，另允许一次突发 120 个，超出后应答 `429`。`NGINX_EDGE_RATE_LIMIT_REQUESTS_PER_SECOND` 和 `NGINX_EDGE_RATE_LIMIT_BURST`，或 `requestsPerSecond` 和 `burst`，可以更改这些数字。只在网关能看到每个访问者自己的地址时才开启它：在隐藏该地址的代理或负载均衡器之后，所有访问者共用一个限额。请参阅[访问者地址](/docs/installation/docker-compose#访问者地址)，以及 Helm chart 中的 `nginx.service.externalTrafficPolicy`。

## 控制谁可以登录

- **单点登录。** 无论社区版还是企业版，都可以通过你的身份提供商用 SAML 或 OpenID Connect 让人们登录：请参阅 [SSO](/docs/identity/sso)，以及一次为所有项目设置的[全局 SSO](/docs/identity/global-sso)。接受 PIV 或 CAC 凭据的身份提供商，就是通过这种方式把它们带到 OneUptime 的。
- **强制使用。** 在 **Admin Dashboard > 设置 > 单点登录** 中为整个服务器开启 **登录时要求使用 SSO**：此后每个项目都会要求除主管理员以外的所有人使用 SSO，登录页面也只提供 SSO。
- **登录链接。** 登录页面会提供通过电子邮件向用户发送链接，无需密码即可登录；双因素身份验证仍然适用。在 **Admin Dashboard > 设置 > 认证** 中关闭 **允许使用电子邮件链接登录**，即可将其从页面上移除，并使已发送的链接失效。请参阅 [使用电子邮件链接登录](/docs/introduction/your-account#使用电子邮件链接登录)。
- **双因素身份验证。** 使用密码登录的人可以添加身份验证器应用或安全密钥作为第二重验证。
- **主管理员的双因素身份验证。** 在 **Admin Dashboard > 设置 > 认证** 中开启 **要求每位主管理员使用双因素身份验证** 后，每位用密码或邮件中的链接登录的主管理员也要完成第二步，之后才成为主管理员的人也一样。开启时，没有第二重验证的主管理员会被登出（开启它的会话除外），他们每个人会在下次登录时设置身份验证器应用或安全密钥。开启期间，任何主管理员都不能关闭自己的双因素身份验证。账户由单点登录创建的主管理员不在此列：他们的身份提供商会要求第二重验证。只有用邮件中的链接登录时，他们才也要完成第二步。
- **账户。** 通过 [SCIM](/docs/identity/scim)（Enterprise Edition）从你的身份提供商创建和删除账户，这样离开的人会在其账户被删除时失去访问权限。
- **邀请建议。** 当人们输入要邀请的地址时，OneUptime 会建议他们自己项目中的人员，而只向主管理员提供服务器上的每个账户。如果服务器托管多个组织，请在 **Admin Dashboard > 设置 > 认证** 中保持 **建议此服务器上的所有帐户** 关闭：开启后，任何可以邀请人员加入项目的人都能看到服务器上每个账户的姓名和电子邮件。
- **无需邀请即可加入。** 被添加到团队的人要先接受邀请。如果服务器托管多个组织，请在 **Admin Dashboard > 设置 > 认证** 中保持 **无需邀请即可将人员添加到团队** 关闭：开启后，任何可以把人添加到团队的人，都能把服务器上的任意账户拉进自己的项目，而无需询问账户的主人。请参阅 [无需邀请即可添加人员](/docs/permissions/inviting-people#无需邀请即可添加人员)。
- **会话。** 使用[会话时长](/docs/self-hosted/session-length)（Enterprise Edition）限制一次登录能持续多久，以及它可以闲置多久。
- **最小权限。** 只给每个人、团队和 API 密钥它所需要的权限，并为每个 API 密钥设置到期日期。请参阅[权限](/docs/permissions/index)。

### 让主管理员重新登录

丢失第二步或密码的主管理员，可以请另一位主管理员为其重置。如果只有一位主管理员，在 OneUptime 运行的地方执行一条命令，就能让其重新登录：

:::tabs
@tab Docker Compose
在安装 OneUptime 的文件夹中：

```bash
sh Scripts/Install/WithConfig.sh docker compose exec -T app oneuptime recover-admin you@example.com
```
@tab Kubernetes
```bash
kubectl exec deploy/<release>-app -n <namespace> -- oneuptime recover-admin you@example.com
```
:::

该命令会移除该账户的身份验证器应用、通行密钥、安全密钥和备用代码，结束其会话，并输出一个用于选择新密码的链接。链接在一天内有效，只能使用一次，任何拿到它的人都能使用。如果之前需要第二步，之后仍然需要：该账户会在下次登录时设置新的第二步。该命令仅对主管理员有效，并会记录在其项目的 [审计日志](/docs/configuration/audit-logs)（Enterprise Edition）中。

在独立快速开始上，运行 `docker compose -f compose.quickstart.yml exec -T app oneuptime recover-admin you@example.com`。

## 记录发生的事情

- 在每个项目中开启[审计日志](/docs/configuration/audit-logs)（Enterprise Edition）。每个条目都会记录谁执行了操作、对哪个资源做了什么，以及所做的更改；没有人能编辑或删除条目，条目会保留 7 到 180 天。
- 在条目被记录时就把它们发送到你的 SIEM、syslog 接收器或存储中，以便保留更久：请参阅[审计日志导出](/docs/configuration/audit-log-export)。
- Kubernetes 审计日志，以及负载均衡器和节点的日志，由你的平台提供。

## 将密钥保存在你的密钥存储中

通过 chart 的 `existingSecret` 值和 `externalSecrets`，以你创建的 Kubernetes Secret 的形式把 chart 所需的密码和密钥交给它，而不是写在 `values.yaml` 中。[密钥](/docs/self-hosted/secrets)列出了每一项、更改它会破坏什么，以及如何轮换它。轮换 `encryptionSecret` 时只能使用该页描述的轮换 Job：只换上一个新值会使所有已存储的凭据都无法读取。请把 `ENCRYPTION_SECRET` 的副本和你的备份放在一起：在没有它的情况下恢复的备份，会把其中的每个凭据都读成空值。

### 从文件读取密钥

以下每个设置都可以改为从文件读取。把 `NAME_FILE` 设为文件的路径，例如 `ENCRYPTION_SECRET_FILE=/run/secrets/encryption_secret`，OneUptime 就会从该文件读取 `NAME`，并去掉其前后的空格和换行：

- `ENCRYPTION_SECRET`、`ENCRYPTION_SECRET_PREVIOUS`、`ONEUPTIME_SECRET` 和 `REGISTER_PROBE_KEY`
- `CLICKHOUSE_PASSWORD`，以及 Valkey 的密码：`VALKEY_PASSWORD` 和 `VALKEY_SENTINEL_PASSWORD`
- 服务器的电子邮件密钥：`GLOBAL_EMAIL_SMTP_PASSWORD`、`GLOBAL_EMAIL_SMTP_OAUTH_CLIENT_SECRET`、`GLOBAL_EMAIL_SENDGRID_API_KEY`、`GLOBAL_EMAIL_AMAZON_SES_SECRET_ACCESS_KEY`、`GLOBAL_EMAIL_MAILGUN_API_KEY`、`GLOBAL_EMAIL_POSTMARK_SERVER_TOKEN` 和 `GLOBAL_EMAIL_RESEND_API_KEY`
- `GLOBAL_TWILIO_AUTH_TOKEN`、`VAPID_PRIVATE_KEY` 和 `LETS_ENCRYPT_ACCOUNT_KEY`
- `DATABASE_PASSWORD`，与以前一样

当 `NAME` 和 `NAME_FILE` 都已设置时，以文件为准。OneUptime 启动时，它的日志会列出它从文件读取的每个设置，并在 `NAME` 持有另一个值时指出这一点。它从不在日志中记录文件的内容。遇到无法读取的文件或空文件时，它会停止，日志会指出该设置和该文件。

### Docker Compose

`config.env` 保存着 Docker Compose 安装的每个密码和密钥，因此只应由它的所有者读取：

- `npm start` 和安装程序创建的 `config.env` 只有其所有者能读写（模式 `600`）。对于你自己从 `config.example.env` 复制而来的 `config.env`，`npm start` 也会在把密钥写入其中之前这样设置。
- 对于服务器的其他用户可以读取或更改的旧 `config.env`，`npm start` 和 `npm run doctor` 会发出警告。用 `npm run doctor -- --fix` 把它设为私有，或者运行：

```bash
chmod 600 config.env
```

- 以拥有 `config.env` 的用户或 root 身份运行 `npm start`、`npm run update`、`npm run doctor` 和 `npm run backup`。其他用户无法读取私有的 `config.env`：`npm start`、`npm run update` 和 `npm run doctor` 会停止，并说明它属于谁以及应该运行什么。要把安装交给另一个用户，请用 `sudo chown <user> config.env` 把该文件交给他们。
- 没有容器会读取 `config.env`：`npm start` 会把其中的设置交给 Docker Compose。私有的 `config.env` 对 OneUptime 本身没有任何影响。

要让某个密钥完全不出现在 `config.env` 中，请把它作为 Docker secret 交给应用。以 `ENCRYPTION_SECRET` 为例：

:::steps
### 把密钥放进文件

把 OneUptime 正在使用的密钥写入一个只有应用能读取的文件。应用以 UID 1000 运行。请保持同一个密钥：新的密钥无法读取 OneUptime 已加密的内容。

```bash
sudo install -d -m 700 /etc/oneuptime
sh Scripts/Install/WithConfig.sh sh -c 'printf "%s\n" "$ENCRYPTION_SECRET"' | sudo tee /etc/oneuptime/encryption_secret > /dev/null
sudo chown 1000 /etc/oneuptime/encryption_secret
sudo chmod 400 /etc/oneuptime/encryption_secret
```

### 把文件交给应用

在 `docker-compose.yml` 旁边创建 `docker-compose.override.yml`，或把以下内容添加到你已有的该文件中：

```yaml title="docker-compose.override.yml"
services:
  app:
    secrets:
      - encryption_secret
  ingress:
    secrets:
      - encryption_secret
    environment:
      ENCRYPTION_SECRET_FILE: /run/secrets/encryption_secret
secrets:
  encryption_secret:
    file: /etc/oneuptime/encryption_secret
```

ingress 只有在无法向应用索取证书时才会读取该密钥。

### 让 OneUptime 指向该文件

在 `config.env` 中清空 `ENCRYPTION_SECRET`，并指定该文件：

```ini title="config.env"
ENCRYPTION_SECRET=
ENCRYPTION_SECRET_FILE=/run/secrets/encryption_secret
```

### 重新启动 OneUptime

```bash
npm start
```

应用会说明它从哪里读取了密钥：

```bash
sh Scripts/Install/WithConfig.sh docker compose logs app | grep ENCRYPTION_SECRET_FILE
```

它会输出 `ENCRYPTION_SECRET is read from /run/secrets/encryption_secret, the file ENCRYPTION_SECRET_FILE names.`
:::

请把密钥的副本和你的备份放在一起：`npm run backup` 保存的是数据库，而恢复后的数据库需要同一个 `ENCRYPTION_SECRET`。

To rotate a key kept in a file without putting the old key back in `config.env`, copy the old key into a second secret file, mount it for the app, and set `ENCRYPTION_SECRET_PREVIOUS_FILE` in `config.env` to its path while the rotation runs.

`VAPID_PRIVATE_KEY`、`LETS_ENCRYPT_ACCOUNT_KEY`、`GLOBAL_TWILIO_AUTH_TOKEN` 和以 `GLOBAL_EMAIL_` 开头的密钥也可以用同样的方式迁移，只是不需要 ingress：只有应用会读取它们。请把 `ONEUPTIME_SECRET`、`REGISTER_PROBE_KEY`、`CLICKHOUSE_PASSWORD` 和 `VALKEY_PASSWORD` 留在 `config.env` 中：ingress、探测器，以及 Docker Compose 运行的 ClickHouse 和 Valkey 也从那里读取它们。

### Kubernetes

chart 从 Kubernetes Secret 为每个 Pod 提供其密钥。要改为从你的密钥存储读取它们，请用 [Secrets Store CSI Driver](https://secrets-store-csi-driver.sigs.k8s.io/) 及其适用于你的存储的提供程序，把它们挂载为文件：HashiCorp Vault、AWS Secrets Manager、Azure Key Vault 或 Google Secret Manager。然后让 `NAME_FILE` 指向每个文件。

在该发布的命名空间中创建一个名为 `oneuptime-secrets` 的 `SecretProviderClass`，让它把密钥放进名为 `encryption-secret` 的文件。然后在 `values.yaml` 中添加：

```yaml title="values.yaml"
extraVolumes:
  - name: oneuptime-secrets
    csi:
      driver: secrets-store.csi.k8s.io
      readOnly: true
      volumeAttributes:
        secretProviderClass: oneuptime-secrets
extraVolumeMounts:
  - name: oneuptime-secrets
    mountPath: /mnt/secrets
    readOnly: true
extraEnv:
  - name: ENCRYPTION_SECRET_FILE
    value: /mnt/secrets/encryption-secret
```

顶层的 `extraVolumes`、`extraVolumeMounts` 和 `extraEnv` 会作用于读取这些密钥的每个服务，因此每个服务读取的都是同一个密钥。chart 仍会从它的 Secret 设置 `ENCRYPTION_SECRET`：以文件为准，每个 Pod 启动时，其日志都会指出该文件。

To rotate a key mounted from your secret store without copying the old key into a Kubernetes Secret, mount the old key as a second file (such as `/mnt/secrets/encryption-secret-previous`) and set `encryptionSecretRotation.previousSecret.file` to its path. The chart sets `ENCRYPTION_SECRET_PREVIOUS_FILE` on every pod and on the rotation Job.

使用 `ONEUPTIME_SECRET_FILE` 时，`helm test`、doctor CronJob 和 CloudNativePG 备份报告也从同一个文件读取集群密钥，因此 chart 也会把存放该文件的卷挂载到它们的 Pod 中。这两个 CronJob 以各自的服务账号运行：`<release>-doctor` 和 `<release>-postgresql-cnpg-backup-report`。按名称放行服务账号的存储也必须放行它们。

把安装正在使用的密钥放进你的存储。新的密钥无法读取 OneUptime 已加密的内容。下面的命令会输出 chart 生成的密钥：

```bash
kubectl get secret <release>-secrets -n <namespace> -o jsonpath='{.data.encryption-secret}' | base64 -d
```

使用 HashiCorp Vault 时，请使用它的 CSI 提供程序。Vault Agent Injector 需要在每个 Pod 上添加注解，而 chart 不允许你添加。chart 运行的数据库的密码保留在 chart 的 Secret 中：数据库从那里读取它们。

## 保护静态数据

OneUptime 把配置和任务队列保存在 PostgreSQL 中，把遥测保存在 ClickHouse 中，把缓存保存在 Valkey 中。请用你的存储平台加密它们使用的卷。备份它们，并测试恢复：Enterprise Edition 会把 PostgreSQL 和 ClickHouse 备份到你运行的 S3 兼容存储中，详见[备份](/docs/installation/backups)。

ClickHouse 自己也会保留记录。它会把运行的每个查询连同填入的值写入 `system.query_log`，并在 `debug` 和 `trace` 日志级别下，把它规划的条件写入服务器日志和 `system.text_log`。安全扫描发送它们要查找的词语的方式，使这些记录在任何日志级别下都不会包含这些词语。比较某个人的值的读取也以同样的方式发送这些值，并且在集群上，这些值也不会出现在发给每个分片并由其记录下来的查询中：某人搜索的地址以及清理规则用来隐藏它的令牌、安全案例的电子邮件、地址、URL 和哈希、在威胁情报中查找的值、监视列表的条目、读取其网络流量的地址、包含某个值的指标名称，以及数据类型的模式（包括你自己的）。如果你把 ClickHouse 设置为使用旧版分析器（`enable_analyzer = 0`），某些版本（包括 24.8）的 `trace` 行仍可能显示这些读取之一通过索引查找的值。其他读取会按原样发送它们的值，例如日志搜索的文本或在筛选器中输入的地址。OneUptime 自带的 ClickHouse 以 `warning` 级别记录日志，并且只把系统日志保留有限的时间。如果你运行自己的 ClickHouse，也请这样做：像 [Clickhouse/config.d](https://github.com/OneUptime/oneuptime/tree/main/Clickhouse/config.d) 中的文件那样，设置 `<logger><level>warning</level></logger>`，并为 `system.query_log` 和 `system.text_log` 设置 TTL。

## 修补

按照[供应链安全](/docs/self-hosted/supply-chain-security)所示，在每个版本运行之前检查它，并在[升级](/docs/installation/upgrading)中阅读它的说明。OneUptime 在 GitHub 上发布安全公告；在无法访问互联网的网络中，[更新检查](/docs/self-hosted/update-checks)可以从镜像源读取它们，并在某条公告影响你运行的版本时通知你的主管理员。

入口网关运行的是 nginx，OneUptime 把它构建在自己的 `nginx` 镜像中，因此 nginx 的安全修复会随 OneUptime 的版本到达你手中。要查看你的网关运行的是哪个 nginx（在 Docker Compose 上，请在安装 OneUptime 的文件夹中运行）：

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec ingress nginx -v
```
@tab Kubernetes
```bash
kubectl exec -n <namespace> deploy/<release>-nginx -- nginx -v
```
:::

### 在可以升级之前关闭 HTTP/2

只有当网关自己为你的安装地址终止 TLS 时，它才会在该地址的 HTTPS 端口上使用 HTTP/2，所用证书可以是 Let's Encrypt 证书（Docker Compose 上为 `PROVISION_SSL=true`，Kubernetes 上为 `ssl.provision: true`），也可以是你自己的证书（`SSL_CERTIFICATE_FILE`、`ssl.certificate.existingSecret`）；此外，它还会在 OTLP over gRPC 端口 4317 上不经 TLS 使用 HTTP/2。当你自己的负载均衡器或 Ingress 在它前面终止 TLS 时，网关在 HTTPS 端口上只使用 HTTP/1.1。

因此，当 nginx 修复了 HTTP/2 中的漏洞而你暂时还无法升级 OneUptime 时，请在终止 TLS 的网关上关闭 HTTP/2。升级才是真正的修复，这个设置只是在你能够升级之前关闭 HTTP/2。例如，nginx 1.30.7 修复了 CVE-2026-123007 和 CVE-2026-123633，这两个漏洞让任何能访问网关的人都可以使其 worker 进程崩溃，甚至可能在其中运行代码。使用更旧 nginx 的网关同时存在这两个漏洞，而且来自一个还没有此设置的版本：请升级它。

:::tabs
@tab Docker Compose
```bash title="config.env"
NGINX_HTTP2=off
```

然后用新的 `config.env` 重新创建容器：

```bash
npm run start
```
@tab Kubernetes
```yaml title="values.yaml"
nginx:
  http2: false
```

然后应用它：

```bash
helm upgrade my-oneuptime oneuptime/oneuptime -f values.yaml
```
:::

之后网关的日志会显示 `HTTP/2 is off`。请求 HTTP/2 的请求会得到 HTTP/1.1：HTTP/2 关闭时，下面的命令输出 `1.1`，开启时输出 `2`。

```bash
curl -s -o /dev/null -w '%{http_version}\n' --http2 https://oneuptime.example.com
```

- **哪些会停止工作。** 发往你的安装地址的 OTLP over gRPC。gRPC 需要 HTTP/2，因此网关会拒绝导出器的连接，导出器会报告一个与应用层协议有关的 TLS 错误。OTLP over HTTP 继续正常工作，浏览器会切换到 HTTP/1.1。
- **持续多久。** 直到你把它改回来：`NGINX_HTTP2=on`，或在 Kubernetes 上设置 `nginx.http2: true`。重启和升级都会保留它，因此一旦你的网关运行已修复的 nginx，请把它改回来。在此之前，Docker Compose 上的 `npm start` 和 `npm run doctor`，以及 Kubernetes 上的 `helm install` 和 `helm upgrade`，都会提示它处于关闭状态。
- **它修复不了什么。** HTTP/2 之外的任何问题。nginx 1.30.7 还修复了 CVE-2026-118899，这是一个通过 TLS 1.3 发起的拒绝服务漏洞，会影响每个带证书的 HTTPS 监听器，包括使用自有域名的状态页的监听器。只有升级才能修复它。

## 加密与 FIPS 140

OneUptime 的镜像不是经过 FIPS 140 验证的构建。它的服务在构建时就带有所用的密码库，例如 OpenSSL 和 AWS-LC，而其中没有一个是经过 FIPS 140 验证的模块。PostgreSQL、ClickHouse 和 Valkey 使用它们自己的密码库。以 FIPS 模式运行你的节点，并不会改变容器内运行的内容。

在要求使用经过 FIPS 140 验证的密码功能的地方：

- 在使用经过验证模块的负载均衡器或 Ingress 控制器上终止来自集群外部的 TLS，并让集群的内部网络留在你的边界之内。
- 用你的存储平台中经过验证的模块加密数据库的卷。
- 就你的要求与 [OneUptime](mailto:sales@oneuptime.com) 联系。

### 后量子密码学（TLS 1.3 混合密钥交换）

当 OneUptime 的 nginx 入口终止 TLS 时（用于自定义域名状态页，或通过 `PROVISION_SSL=true` / `SSL_CERTIFICATE_FILE` 为你的安装地址提供 HTTPS），它默认使用 `TLSv1.2 TLSv1.3`，并将后量子混合 ML-KEM 密钥交换组置于经典 ECDHE 回退之前：

- **默认混合组：** `X25519MLKEM768`、`SecP256r1MLKEM768` 和 `SecP384r1MLKEM1024`（NIST FIPS 203 ML-KEM 与经典 X25519 / NIST P-256 / P-384 结合），对未通告混合组的客户端自动回退到 `X25519`、`prime256v1`、`secp384r1` 和 `secp521r1`。
- **严格 TLS 1.3 或自定义组：** 设置 `NGINX_SSL_PROTOCOLS="TLSv1.3"`（Helm 中为 `nginx.sslProtocols: "TLSv1.3"`）可禁用 TLS 1.2，或覆盖 `NGINX_SSL_ECDH_CURVE`（Helm 中为 `nginx.sslEcdhCurve`）以自定义 OpenSSL 组列表。绝不接受已弃用的协议（`TLSv1`、`TLSv1.1`、`SSLv3`）。 The ingress offers only the groups the OpenSSL its nginx links knows, in your order, and its log names any it left out, such as the ML-KEM groups before OpenSSL 3.5, or a typo: with none it knows, it offers `auto`, OpenSSL's own choice.
- **可观测性与验证：** 入口访问日志中的每条 HTTPS 记录都会写入 `tls_proto`、`tls_cipher` 和 `tls_group`（`$ssl_curve`），便于审计使用混合 ML-KEM 与经典 ECDHE 的流量占比。你也可以使用 OpenSSL 3.5+ 测试实时端点：

```bash
openssl s_client -connect oneuptime.example.com:443 -tls1_3 -groups X25519MLKEM768 </dev/null 2>&1 | grep -E 'Protocol|Cipher|Negotiated TLS1\.3 group'
```

这可以保护 TLS 1.3 密钥协商免受“先截获、后解密”威胁。在公共 CA 和浏览器完成对后量子签名的标准化之前，X.509 服务器证书仍保持经典算法（ECDSA/RSA），且上方的 FIPS 140 说明仍然适用。

## 检查清单

| 要求 | 在哪里满足 |
| --- | --- |
| 容器不以 root 运行、不允许权限提升、丢弃能力 | Helm chart 的默认设置；数据库、探测器和全局 Runner 另需 `platform.preset: restricted` |
| 没有不必要的出站连接 | 离线隔离安装的 values，以及你的网络策略 |
| 加密传输 | 在你的负载均衡器或 Ingress 上的 TLS |
| 集中登录、多因素身份验证 | 开启 **登录时要求使用 SSO** 的 SSO，以及你的身份提供商的验证因素 |
| 账户生命周期 | 来自你的身份提供商的 SCIM |
| 会话限制 | 会话时长 |
| 防篡改且集中保存的审计轨迹 | 审计日志和审计日志导出 |
| 来源可知的软件 | 镜像和 chart 的签名、SBOM、漏洞报告 |
| 密钥不放在可读取的文件中 | 只有所有者能读取的 `config.env`；配合 Docker secret 或 CSI 密钥卷使用的 `NAME_FILE` 设置 |
| 经过 FIPS 140 验证的密码功能 | 如上所述，你的负载均衡器、Ingress 和存储 |

## 后续步骤

:::cards
- [NIST SP 800-53 控制项映射](/docs/self-hosted/nist-800-53): 每个控制族中 OneUptime 涵盖什么、哪些仍由你负责。
- [供应链安全](/docs/self-hosted/supply-chain-security): 在每个镜像和 chart 运行之前检查它们。
- [离线（气隙）安装](/docs/installation/air-gapped): 把版本带进没有互联网的网络。
:::
