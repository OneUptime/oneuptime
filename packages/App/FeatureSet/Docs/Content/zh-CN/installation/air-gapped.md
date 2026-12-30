# 离线（气隙）安装

在没有通往互联网路由的 Kubernetes 集群上安装 OneUptime，或者用 [Docker Compose](#docker-compose) 把它安装在一台单独的服务器上。你把某个版本的镜像和它签名的 Helm chart 带进隔离网络，让 chart 指向你自己的镜像仓库，并离线激活 Enterprise Edition 的许可证。这些镜像和 chart 与其他所有安装使用的完全相同：没有单独的离线隔离版。

:::cards
- [把版本带进隔离网络](#把版本带进隔离网络): 一个脚本保存每个镜像和 chart，并把它们加载到你的镜像仓库中。
- [从你的镜像仓库安装](#从你的镜像仓库安装): 让 chart 指向内部的 values。
- [离线激活 Enterprise Edition 许可证](#离线激活-enterprise-edition-许可证): 一个签名的令牌，在安装内部验证。
- [仍会向外连接的内容](#仍会向外连接的内容): 剩下的每个连接，以及可以改用什么。
- [Docker Compose](#docker-compose): 从离线包或你自己的镜像仓库安装和更新单台服务器。
:::

## 开始之前

- **一台联网的机器**，能访问互联网，装有 [Helm 3](https://helm.sh/docs/intro/install/)，以及用来复制镜像的 `crane`、`skopeo` 或 `docker` 之一。
- **隔离网络内的一个镜像仓库**，供你的集群从中拉取镜像；如果它要求凭据，还需要一个用于它的 Kubernetes 镜像拉取 Secret。
- **隔离网络内的一台机器**，能访问该镜像仓库，装有同一个镜像工具，以及用于集群的 `helm` 和 `kubectl`。

## 把版本带进隔离网络

:::steps
### 下载脚本

在联网的机器上，下载每个 OneUptime（包括 OneUptime Cloud）都提供的脚本：

```bash
curl -fsSL https://oneuptime.com/install/air-gapped -o air-gap.sh
```

### 查看版本运行哪些镜像

```bash
bash air-gap.sh images --version 14.0.102
```

它会下载该版本的 chart，并列出它运行的每个镜像：OneUptime 自己的镜像，以及 chart 部署的 PostgreSQL、ClickHouse 和 Valkey 镜像。加上 `--values values.yaml`，你的 values 开启的组件（例如 PgBouncer、vLLM 或数据库 operator）的镜像也会列出；对于 Enterprise Edition，再加上 `--edition enterprise`。

### 检查签名

趁还能访问 Sigstore，检查每个镜像和 chart 是否就是 OneUptime 发布的那些：请参阅[供应链安全](/docs/self-hosted/supply-chain-security)。

### 保存离线包

```bash
bash air-gap.sh save --version 14.0.102 --values values.yaml
```

它会写出文件夹 `oneuptime-air-gap-14.0.102`：每个镜像各存为一个文件、带签名的 chart、在安装运行后检查安装的 `diagnose.sh`，以及含有每个文件校验和的 `SHA256SUMS`。它保存的是 `linux/amd64` 镜像；对于 Arm 集群，请加上 `--platform linux/arm64`。

### 把文件夹带进隔离网络

按照你的网络允许的方式，把整个文件夹复制到隔离网络中。到了另一边，其中的任何内容都不需要互联网。

### 推送到你的镜像仓库

在隔离网络内的机器上：

```bash
bash air-gap.sh push --bundle oneuptime-air-gap-14.0.102 --registry registry.example.com
```

它会先依据 `SHA256SUMS` 检查每个文件，只要有一个不一致就会停止，什么都不推送。然后它以相同的名称和标签把每个镜像推送到你的镜像仓库下，并输出让 chart 指向该仓库的 values。如果 `crane` 或 `skopeo` 需要访问一个使用它们不信任的证书的镜像仓库，请加上 `--insecure`。
:::

## 从你的镜像仓库安装

这些 values 用一个设置 `global.imageRegistry` 把每个镜像都改为从你的镜像仓库获取，并关闭 OneUptime 自行建立的每个连接：

```yaml title="values.yaml"
global:
  imageRegistry: registry.example.com
image:
  tag: "14.0.102"
imagePullSecrets:
  - name: internal-registry
updateCheck:
  disabled: true
instanceCheckIn:
  disabled: true
dnsConfig:
  nameservers: []
probes:
  one:
    allowPrivateNetworkMonitors: true
    internetAccessCheckEnabled: false
webhooks:
  allowPrivateNetwork: true
```

| 设置 | 作用 |
| --- | --- |
| `global.imageRegistry` | 以 `air-gap.sh push` 使用的名称，从你的镜像仓库获取 OneUptime 的镜像（包括 Runner 的镜像，chart 的 kubectl Job 也运行它），以及 PostgreSQL、ClickHouse、Valkey、PgBouncer 和 vLLM 镜像。 |
| `image.tag` | 固定为你带进来的版本。 |
| `imagePullSecrets` | 为 chart 运行的每个 Pod 提供你的镜像仓库的拉取 Secret。 |
| `updateCheck.disabled` | 停止每天向 GitHub 的 API 检查新版本和安全公告。请参阅[更新与安全检查](/docs/self-hosted/update-checks)。 |
| `instanceCheckIn.disabled` | 停止每天向 `oneuptime.com` 签到，注册表单也不再提供订阅它的版本邮件的选项。 |
| `dnsConfig.nameservers` | 去掉探测器回退使用的公共解析器，让每次查询都留在你自己的 DNS 上。 |
| `probes.one.internetAccessCheckEnabled` | 让探测器不再向 `google.com` 等知名站点询问自己是否仍能访问互联网：它会按原样报告每一次失败的检查。对于隔离网络内的[自定义探测器](/docs/probe/custom-probe)，请设置 `PROBE_INTERNET_ACCESS_CHECK_ENABLED=false`。 |
| `probes.one.allowPrivateNetworkMonitors`、`webhooks.allowPrivateNetwork` | 允许监视器和 Webhook 访问私有地址，而隔离网络内的每个地址都是私有地址。请参阅[私有网络访问](/docs/self-hosted/private-network-access)。 |

对于 Enterprise Edition，在 `image` 下添加 `type: enterprise-edition`。然后用离线包中的 chart 安装：

```bash
helm install oneuptime oneuptime-air-gap-14.0.102/chart/oneuptime-14.0.102.tgz \
  --namespace oneuptime --create-namespace -f values.yaml
```

> [!NOTE]
> `global.imageRegistry` 会让名称中已经包含镜像仓库的镜像保持原样，例如 CloudNativePG 的 `ghcr.io/cloudnative-pg/postgresql`。`air-gap.sh push` 会列出这些镜像：把指定每个镜像的值（例如 `postgresOperator.cnpg.imageName`）设为它在你的镜像仓库中的副本。chart 可以安装的 operator（KEDA、CloudNativePG 和 Altinity 的 ClickHouse operator）从它们自己的 values 中获取镜像仓库。

## 离线激活 Enterprise Edition 许可证

没有向外路由的 Enterprise Edition 安装，使用签名的许可证令牌而不是许可证密钥来激活。主管理员在 **Admin Dashboard > 设置 > 许可证** 中读取 **实例 ID**，OneUptime 为该实例签发令牌。安装会依据内置在该版本中的签名密钥验证令牌，从不联系 OneUptime。请参阅[离线激活](/docs/self-hosted/enterprise#离线激活与网络隔离的安装)。

## 升级

升级走同样的路径。用 `air-gap.sh save --version` 保存下一个版本的离线包，把它带进隔离网络并推送，修改 `image.tag`，然后在用新的 chart 运行 `helm upgrade` 之前，先在[升级](/docs/installation/upgrading)中阅读该版本的说明。chart 会在你的集群内部，用一个单独的 Job 运行数据库迁移。

## Docker Compose

用 [Docker Compose](/docs/installation/docker-compose) 运行 OneUptime 的服务器，会用它自己的离线包把每个版本带进隔离网络：其中有它的 compose 文件运行的每个镜像（包括数据库和备份的镜像），以及 `npm start` 和 `npm run update` 运行的该版本的文件。同一个脚本在联网的机器上保存离线包，在服务器上加载它。在联网的机器上，它需要 git 和一个镜像工具，而不需要 Helm；服务器需要的则是每个 Docker Compose 安装都需要的：带 Docker Compose 的 Docker、git 和 Node.js。

:::steps
### 保存版本

在联网的机器上：

```bash
bash air-gap.sh save --compose --version 14.0.102
```

它会写出文件夹 `oneuptime-air-gap-14.0.102`：每个镜像各存为一个文件、以只包含这一个版本的 git 仓库形式保存的该版本文件，以及 `SHA256SUMS`。对于 Enterprise Edition，请加上 `--edition enterprise`；对于 Arm 服务器，请加上 `--platform linux/arm64`。`--source` 会从你自己的 OneUptime 仓库副本而不是 GitHub 获取该版本的文件。

### 把它带到服务器上

按照你的网络允许的方式，把整个文件夹复制到服务器上。

### 安装

在服务器上：

```bash
bash air-gap.sh load --bundle oneuptime-air-gap-14.0.102 --install oneuptime
```

它会先依据 `SHA256SUMS` 检查每个文件，只要有一个不一致就会停止，不做任何更改。然后它以 compose 文件运行每个镜像时所用的名称把镜像加载到 Docker 中，把该版本的文件检出到新文件夹 `oneuptime` 中，并写出它的 `config.env`，其中 `APP_TAG` 设为该版本。在那里设置 `HOST` 和下面的设置，然后启动 OneUptime：`cd oneuptime && npm start`。
:::

`config.env` 中的这些设置会关闭 OneUptime 自行建立的每个连接，与上面 chart 的 values 作用相同：

```bash title="config.env"
DISABLE_UPDATE_CHECK=true
DISABLE_INSTANCE_CHECK_IN=true
GLOBAL_PROBE_1_INTERNET_ACCESS_CHECK_ENABLED=false
PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=true
ALLOW_PRIVATE_NETWORK_WEBHOOKS=true
```

剩下的连接就是[仍会向外连接的内容](#仍会向外连接的内容)中列出的那些。它们的设置也在 `config.env` 中：MCP 登录用 `DISABLE_MCP_OAUTH_CLIENT_ID_METADATA_DOCUMENTS=true`，证书吊销检查用 `GLOBAL_PROBE_1_CERTIFICATE_REVOCATION_CHECK_ENABLED=false`，ClamAV 用 `CLAMAV_PRIVATE_MIRROR`、`CLAMAV_DISABLE_FRESHCLAM=true` 或 `CLAMAV_HOST`。

### 从离线包更新

用同样的方式保存下一个版本，把它的文件夹带进隔离网络，然后在安装的文件夹中运行：

```bash
ONEUPTIME_UPDATE_BUNDLE=/path/to/oneuptime-air-gap-14.0.103 npm run update
```

在做任何更改之前，`npm run update` 会依据 `SHA256SUMS` 检查离线包的每个文件，并检查离线包包含的是此安装运行的版本类型（Community Edition 或 Enterprise Edition），且适用于此服务器的处理器。然后它从离线包而不是 GitHub 获取该版本的文件，并经过每次更新都会做的检查：主版本保护、备份和磁盘空间。它在文件迁移之前把镜像加载到 Docker 中，跳过 `docker compose pull`，把 `APP_TAG` 设为该版本并启动它。请先在[升级](/docs/installation/upgrading)中阅读该版本的说明，并且一次只升一个主版本，每个主版本各用一个离线包。`npm run rollback` 以同样的方式回退，使用的是它要回退到的那个版本的离线包：`ONEUPTIME_UPDATE_BUNDLE=/path/to/oneuptime-air-gap-14.0.102 npm run rollback`。

当 `npm run update` 无法访问 GitHub 又没有离线包时，它会说明这一点以及如何从离线包更新，不做任何更改。

### 使用你自己的镜像仓库

如果要改为从隔离网络内的镜像仓库拉取，请像对 chart 那样把离线包推送到该仓库中：

```bash
bash air-gap.sh push --bundle oneuptime-air-gap-14.0.102 --registry registry.example.com
```

然后按照 `push` 输出的形式，把 `config.env` 中的 `IMAGE_REGISTRY` 设为该镜像仓库：

```bash title="config.env"
IMAGE_REGISTRY=registry.example.com
```

此后 Docker Compose 会以 Docker Hub 上的名称从该仓库拉取每个镜像，数据库的镜像也不例外，例如 `registry.example.com/oneuptime/app:14.0.102` 和 `registry.example.com/postgres:15`。`backup.sh`、`restore.sh` 和异地备份副本也从这里获取它们的镜像。带路径的镜像仓库（例如 `registry.example.com:5000/oneuptime`）也一样可用。留空时，镜像来自 Docker Hub。

该版本的文件仍然通过它的离线包带进来：`ONEUPTIME_UPDATE_BUNDLE=<folder> npm run update` 会从离线包中获取这些文件，并以你的镜像仓库的名称加载其中的镜像，因此不会拉取任何内容。如果把隔离网络内的 OneUptime 仓库镜像设为安装的 `origin`，那么在你把该版本推送到镜像仓库之后，`npm run update` 会从这个仓库镜像获取文件，并从你的镜像仓库拉取镜像。

## 仍会向外连接的内容

使用上面的 values 后，OneUptime 不会自行建立任何连出你网络的连接。剩下的连接只有在有人设置或使用它们时才会向外连接：

| 连接 | 何时 | 在隔离网络内 |
| --- | --- | --- |
| 移动应用推送 | 有人在这台服务器上登录 OneUptime 移动应用：推送经由 OneUptime 位于 `oneuptime.com` 的推送中继，或使用你自己令牌的 Expo。 | 改为通过电子邮件、Webhook 或你网络内的聊天服务器呼叫人员。请参阅[推送通知](/docs/self-hosted/push-notifications)。 For air-gapped mobile alerting without APNs/FCM, you can also publish directly to an internal MQTT broker using Enterprise [Custom Notification Channels](/docs/self-hosted/custom-notification-channels#mqtt-broker-transport). Pair it with the auditable, zero-GMS pure-Kotlin [Android MQTT On-Call Companion template](https://github.com/OneUptime/oneuptime/tree/{{RELEASE_GIT_REF}}/Examples/android-mqtt-oncall-companion) for MDM-managed Android alerting. |
| DNS 监视器的 DNSSEC 检查 | 没有设置自己 DNS 服务器的 DNS 监视器会向 `8.8.8.8` 检查 DNSSEC。 | 为每个 DNS 监视器设置你自己的 DNS 服务器。 |
| 域名监视器 | 它们从通过 IANA 找到的各注册局 RDAP 服务器读取注册数据。 | 不使用域名监视器。 |
| 证书吊销检查 | 对于 `https` 地址的监视器，探测器会按证书中写明的地址，询问其颁发机构是否已吊销该证书。 | 对于你自己的证书颁发机构签发的证书，请保持开启：它会在隔离网络内作答。对于公共颁发机构签发的证书，请设置 `probes.one.certificateRevocationCheckEnabled: false`：否则探测器会为每个无法连接的颁发机构等待几秒。 |
| MCP 登录 | 用地址指明其元数据的 MCP 客户端，会从该地址读取元数据。 | 设置 `mcpOAuth.disableClientIdMetadataDocuments: true`。 |
| 证书 | 当你开启 `ssl.provision` 时，安装会为它自己的地址向 Let's Encrypt 申请证书；对于没有上传证书的状态页自有域名，也会如此。 | 用你自己的证书为它自己的地址提供服务，证书来自 `ssl.certificate.existingSecret`（参见[使用你自己的证书](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/configuration.md#use-your-own-certificate)），并为每个状态页的域名上传证书。 要在不禁用 TLS 验证的情况下让 OneUptime、ClickHouse S3/Ceph/MinIO 备份和冷分层以及 SIP Voice Gateway 信任内部 PKI CA，请在 Helm 中设置 `ssl.trustedCaBundle` 或在 Docker Compose 中设置 `TRUSTED_CA_CERTIFICATES_FILE`。 |
| 恶意软件扫描 | 开启 `clamav.enabled` 后，chart 的 ClamAV 在启动时从 `database.clamav.net` 下载特征库，并保持其更新。 | Point `clamav.privateMirror` at an internal CVD signature mirror (with `ssl.trustedCaBundle` for internal-CA HTTPS mirrors), set `clamav.disableFreshclam: true` with preloaded signatures in `clamav.existingSignaturesPvc`, or run a ClamAV daemon of your own and set `clamav.host` to its address. On Docker Compose, set `CLAMAV_PRIVATE_MIRROR` or `CLAMAV_DISABLE_FRESHCLAM=true`. |
| 集成 | 电子邮件、短信和电话、Slack 和 Microsoft Teams、托管的 AI 模型：每一项都只在你设置之后才会连接。 | 使用你自己的邮件服务器、[短信和电话网关](/docs/self-hosted/sms-and-call-gateway)以及[你自己运行的模型](/docs/ai/llm-provider)。 |

[从你的网络向外的连接](/docs/self-hosted/architecture#从你的网络向外的连接)列出了自托管安装建立的每个连接，以及各自对应的页面。

## 故障排除

:::details push 以“does not match SHA256SUMS”停止
某个文件在传输途中发生了变化。请重新复制该文件夹；在每个文件都一致之前，`push` 什么都不会推送。`load` 和 `npm run update` 也会以同样的方式停止，而且是在加载任何镜像或更改任何文件之前。
:::

:::details Pod 一直处于 ImagePullBackOff
检查 `imagePullSecrets` 指定的 Secret 是否存在于该发布的命名空间中，以及 `kubectl describe pod` 显示的镜像是否在你的镜像仓库下。仍然指向其他镜像仓库的镜像，就是 `global.imageRegistry` 保持原样的那种：请参阅[从你的镜像仓库安装](#从你的镜像仓库安装)下的说明。
:::

:::details 其他地方无法正常工作
在 `kubectl` 能访问集群的计算机上运行离线包中的 `diagnose.sh`：`bash oneuptime-air-gap-14.0.102/diagnose.sh --namespace oneuptime`。它会检查 Pod、数据库和人们打开的地址，并说明需要修复什么。请参阅[检查你的安装](/docs/installation/kubernetes#检查你的安装)。
:::

## 后续步骤

:::cards
- [供应链安全](/docs/self-hosted/supply-chain-security): 在每个镜像和 chart 进入隔离网络之前检查它们。
- [加固指南](/docs/self-hosted/hardening): 为受监管的网络加固安装。
- [NIST SP 800-53 控制项映射](/docs/self-hosted/nist-800-53): OneUptime 涵盖什么，以及哪些仍由你负责。
- [企业版](/docs/self-hosted/enterprise): 各个版本、许可证和离线激活。
:::
