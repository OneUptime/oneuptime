# Kubernetes 和 Helm

使用 Helm chart 在你自己的 Kubernetes 集群上运行 OneUptime。这个页面由你的 OneUptime 服务器自己提供，所以不连互联网也能打开，并且描述的是你运行的版本的 chart。chart 接受的每个值都在 chart 自己的文档里，见 [Artifact Hub](https://artifacthub.io/packages/helm/oneuptime/oneuptime)。

:::cards
- [安装 chart](#安装-chart): 一个值文件和两条命令。
- [备份你的数据](#备份你的数据): 把 PostgreSQL 和 ClickHouse 备份到集群之外的存储。
- [保管你的密钥](#保管你的密钥): 没有它们就读不了你的备份。
- [从外部监控 OneUptime](#从外部监控-oneuptime): 它停止时，从别处得知。
- [故障排除](#故障排除): diagnose.sh、Pod 的日志、OneUptime 健康状况，以及首先要检查什么。
:::

## 安装 chart

创建一个 `values.yaml`，写上大家将使用的域名或 IP 地址（不要带 `http://`），以及要运行的规模：

```yaml title="values.yaml"
host: oneuptime.example.com
# One team: small.
# Production: medium.
scale: small
```

`scale` 决定每个 Pod 和卷的大小。`small` 为每个服务运行一个 Pod，适合一个团队或试用。`medium` 为每个服务运行两个 Pod，并开启自动伸缩，适合生产环境。使用 `scale: auto` 时，chart 会根据集群的节点在两者之间选择。[规模与容量规划](/docs/installation/sizing)说明了每种配置能保留多少遥测数据。没有 `scale` 时，每个服务运行一个 CPU 和内存都很少的 Pod，安装说明会指出这样会缺少什么。也可以让脚本读取你的集群并为你生成 `values.yaml`：参见[或者让 configure.sh 来生成](#或者让-configuresh-来生成)。

然后安装 chart：

```bash
helm repo add oneuptime https://helm-chart.oneuptime.com/
helm install my-oneuptime oneuptime/oneuptime -f values.yaml
```

**已生效的标志：** `kubectl get pods` 显示每个 Pod 都是 `Running`，并且该地址能打开 OneUptime。接下来的步骤见[自托管指南](/docs/installation/self-hosting-guide)：HTTPS、管理员账号，以及邮件、短信和电话。

要在集群内部检查，运行 `helm test my-oneuptime --logs`。它会询问 OneUptime 自身出了什么问题，例如连不上的数据库或失败的迁移，并把每个问题连同修复方法一起打印出来。新服务器还没完成的设置步骤，例如邮件和 HTTPS，会被列出，但不会让测试失败。

### 或者让 configure.sh 来生成

`configure.sh` 会读取你的集群、询问与 Docker Compose 安装程序相同的问题，并为 chart 生成带注释的 `values.yaml`：

```bash
curl -fsSLO https://helm-chart.oneuptime.com/configure.sh
bash configure.sh
```

它会询问大家打开的地址、访问 OneUptime 的方式（chart 自带的负载均衡器、你的 ingress 控制器、你的 Gateway，或每个节点上的端口）、HTTPS 终止的位置（在带 Let's Encrypt 证书的 chart 网关处、在你的 ingress 控制器、Gateway 或代理处，还是不启用）、规模、是否使用你自己的数据库，以及是否由 GitOps 工具安装 chart。每个问题都会提供符合所读取集群情况的默认选项。

它使用 `kubectl get` 读取 `kubectl` 当前上下文对应的集群，不会修改集群中的任何内容：

- 节点，用来判断它们运行在哪个云上，以及 `scale: auto` 会根据节点选择哪种规模；
- `LoadBalancer` Service 在该集群中能否获得地址：云厂商的负载均衡器、MetalLB 或 Cilium；
- ingress 类、Gateway 以及 cert-manager 的 ClusterIssuer；
- StorageClass：当没有默认项时，它会说明并列出可选的项；
- 命名空间的 Pod Security 级别，以及集群是否为 OpenShift 或 GKE Autopilot；
- 集群中是否已经运行了 KEDA 或 CloudNativePG；
- 该地址的 DNS 解析结果。

它写入的配置分别用一个词 `exposure` 和 `tls` 说明访问 OneUptime 的方式和 TLS 终止位置，并在每项设置旁附带注释。它会用 `helm template` 对照 chart 校验这些配置，然后输出用于以此配置安装 OneUptime 的 `helm upgrade --install` 命令。它不会询问任何密码，也不会将密码写入文件。你自己的数据库以及使用 `helm template` 渲染 chart 的 GitOps 工具需要 Secret；针对这些情况，它会生成 `oneuptime-secrets.sh`，其中包含首次安装前执行一次的 `kubectl create secret` 命令。

要在不提问的情况下运行（例如在 CI 中），将 `ONEUPTIME_HOST` 及其他回答设为环境变量即可；`bash configure.sh --help` 会列出所有变量：

```bash
ONEUPTIME_HOST=oneuptime.example.com ONEUPTIME_EXPOSURE=ingress \
  ONEUPTIME_TLS=external ONEUPTIME_SCALE=medium bash configure.sh
```

它需要 `kubectl`、`helm` 以及 bash 3.2 或更高版本（即 macOS 自带的 `/bin/bash`）。如果无法访问集群，它会仅根据你的回答生成配置。

### 创建管理员账号

新服务器上的第一个账号会成为它的主管理员，并且只有带着服务器设置令牌的注册链接才能创建它。chart 把令牌保存在 `my-oneuptime-secrets` Secret 中，`helm install` 会打印出用来打印该链接的命令：

```bash
echo "http://oneuptime.example.com/accounts/register?setup=$(kubectl get secret my-oneuptime-secrets -o jsonpath='{.data.setup-token}' | base64 -d)"
```

要让 OneUptime 在启动时创建账号，不用浏览器，请把它的密码放进一个 Secret，并在 `values.yaml` 中写上这个 Secret 的名字：

```bash
kubectl create secret generic oneuptime-first-admin --from-literal=password='<15 to 100 characters>'
```

```yaml title="values.yaml"
firstAdmin:
  email: you@example.com
  existingSecret:
    name: oneuptime-first-admin
```

服务器有了账号之后，两者都不再使用，你可以删除那个 Secret。要从第一次启动起就关闭注册，让只有受邀加入项目的人才能创建账号，请同时设置 `disableSignup: true`。OneUptime 只在服务器还是新的时候读取一次：之后由 Admin Dashboard 中 **设置 > 认证** 下的 **允许注册** 决定。

### 检查你的安装

有东西不工作时，在 `kubectl` 能访问集群的电脑上运行 `diagnose.sh`。它像 doctor 检查 Docker Compose 那样检查 Helm 安装：每个 Pod 以及某个 Pod 无法启动的原因、卡住的升级、PostgreSQL、ClickHouse 和 Valkey、OneUptime 自己报告的问题、大家打开的地址及其证书，以及 ingress。它只读取，最后会列出发现的问题，最严重的在前，每个都附有修复方法。每个 OneUptime 都提供与自身版本对应的脚本：

```bash
curl -fsSL http://oneuptime.example.com/install/diagnose -o diagnose.sh
bash diagnose.sh
```

它会自己找到 release 及其命名空间；找不到时，请用 `--namespace` 和 `--release` 指定。OneUptime 没有响应时，请从 `https://oneuptime.com/install/diagnose` 下载脚本，这是最新版本的脚本，也能检查较早的版本。有需要修复的问题时，它以 `1` 退出；无法运行某项检查时，以 `2` 退出。

### 不用 bash 进行检查

在没有 bash 的电脑上（包括 Windows），[OneUptime CLI](/docs/cli/index) 只用 `kubectl` 就能检查该 release：

```bash
oneuptime doctor --kubernetes
```

它像 `diagnose.sh` 那样找到 release 及其命名空间，也像它一样接受 `--namespace`、`--release`、`--context`、`--logs` 和 `--json`。它检查最先出问题的地方，沿用 `diagnose.sh` 给其发现的 ID 和相同的退出代码：每个 Pod 以及某个 Pod 无法启动的原因、节点、升级时的 migrate Job、卷、自动伸缩、chart 在你的 values 中发现的问题、OneUptime 自己报告的问题，以及从你的电脑访问大家打开的地址的情况。`diagnose.sh` 还会从数据库的 Pod 内部检查数据库，检查资源使用情况和 ingress，并写入支持包。

## 备份你的数据

OneUptime 把数据保存在集群的持久卷上：PostgreSQL 保存你的项目、监视器、事件、状态页和用户，ClickHouse 保存你的日志、链路追踪和指标。请用下面任一方式，把两者都备份到集群之外的存储：

- **企业版的定时备份。** 在 Admin Dashboard 的 **设置 > 备份** 中设置。参见[备份](/docs/installation/backups)。
- **云服务商对持久卷的备份**，例如定时为 PostgreSQL 和 ClickHouse 的磁盘做快照。
- **CloudNativePG 的卷快照备份**，适用于 PostgreSQL 运行在 CloudNativePG operator 上的情况。在 `values.yaml` 中开启，然后应用改动：

```yaml title="values.yaml"
postgresOperator:
  cnpg:
    enabled: true
    backup:
      enabled: true
      schedule: "0 0 3 * * *"
```

```bash
helm upgrade my-oneuptime oneuptime/oneuptime -f values.yaml
```

按上面的计划，PostgreSQL 每天 03:00 备份一次。CloudNativePG 不会删除旧的卷快照，不再需要的请自己删除。[灾难恢复](/docs/installation/disaster-recovery)说明了每种方式可能丢失多少数据，以及如何演练恢复。

### 告诉 OneUptime 你的备份情况

除非你的快照告诉 OneUptime，否则它看不到它们。让你的备份工具在每次备份完成时运行这条命令，备份失败时把 `succeeded` 换成 `failed`：

```bash
kubectl exec deploy/my-oneuptime-app -- oneuptime backup-check-in succeeded
```

这条命令在持有集群密钥的 OneUptime app Pod 中运行，告诉 OneUptime 刚刚有一次备份完成。在 `kubectl` 能访问你的集群的任何地方运行它。

这条命令还可以用 `--size-bytes` 说明备份有多大，用 `--finished-at` 说明它何时完成，例如 `--finished-at 2026-12-04T03:00:00Z`。没有 `--finished-at` 时，OneUptime 以命令运行的时间为准。

随后，Admin Dashboard 的 **服务器设置** 页面上的备份一项会显示最近一次备份完成的时间。最近一次失败时它会说明；7 天内没有任何备份完成时，它会把你的备份显示为已过期。

开启 CloudNativePG 的备份后，chart 会替你告诉 OneUptime：每小时，一个小 CronJob 会报告最新一次备份的结果。要关闭它，请设置 `postgresOperator.cnpg.backup.reportToOneUptime.enabled: false`。

使用 Velero 时，在你的 Schedule 中添加一个备份后 hook。Velero 会在备份完 OneUptime 的 app Pod 之后，在这个 Pod（它有集群密钥）中运行该 hook。它告诉 OneUptime 有一次备份运行了，但不说明备份的每一部分是否都成功：

```yaml title="velero-schedule.yaml"
apiVersion: velero.io/v1
kind: Schedule
metadata:
  name: oneuptime
  namespace: velero
spec:
  schedule: "0 3 * * *"
  template:
    includedNamespaces:
      - default # OneUptime's namespace
    hooks:
      resources:
        - name: tell-oneuptime
          labelSelector:
            matchLabels:
              app: my-oneuptime-app
          post:
            - exec:
                container: my-oneuptime-app
                command:
                  - /usr/local/bin/oneuptime
                  - backup-check-in
                  - succeeded
                onError: Continue
```

使用其他工具时，在运行备份的脚本末尾加上这条命令，这样失败的备份也会报告出来：

```bash
if <your backup command>; then outcome=succeeded; else outcome=failed; fi
kubectl exec deploy/my-oneuptime-app -- oneuptime backup-check-in "$outcome"
```

如果你的备份无法运行这条命令，请改为在备份一项上点击 **此服务器已有备份**，OneUptime 会采信你的说法。

## 保管你的密钥

OneUptime 加密的内容，只能用加密时所用的 `encryptionSecret` 读取。请在 `values.yaml` 中自己设置 `oneuptimeSecret` 和 `encryptionSecret`，这样升级不会替换它们，并把一份副本和备份一起保存在集群之外：

```yaml title="values.yaml"
oneuptimeSecret: <random string>
encryptionSecret: <random string>
```

## 从外部监控 OneUptime

OneUptime 会在它的邮件、探测器或数据库出故障时通知主管理员，但它是从内部发出通知的。当集群、PostgreSQL、Valkey 或 worker Pod 停止时，内部的任何东西都无法通知任何人。所以也要从别处监控它：从 OneUptime Cloud、从另一个 OneUptime，或者从任何可用性监控服务。

发送心跳：OneUptime 在运行良好时每分钟发送的一个请求，也就是在 PostgreSQL、ClickHouse 和 Valkey 都有响应、并且有服务器在接手它的后台任务的时候。在 OneUptime Cloud 或另一个 OneUptime 上，[创建一个入站请求监视器](/docs/monitor/incoming-request-monitor#创建入站请求监视器)，让它在没有请求到来时变为离线，做法见 [ping 停止时发出警报](/docs/monitor/incoming-request-monitor#10-分钟内没有心跳则标记为离线死人开关)。把它的心跳 URL 放进 `values.yaml`，然后应用这次更改：

```yaml title="values.yaml"
selfMonitoring:
  heartbeatUrl: https://oneuptime.com/heartbeat/YOUR_SECRET_KEY
```

```bash
helm upgrade my-oneuptime oneuptime/oneuptime -f values.yaml
```

每个请求都是一个带着 OneUptime 版本的 POST，除此之外什么都没有。Admin Dashboard 中 **OneUptime 健康状况** 的顶部会显示最近一次发送的时间，以及该 URL 的响应。

如果该监视器的项目[要求每个请求都携带密钥](/docs/monitor/incoming-request-monitor#要求每个请求都携带密钥)，或者其他服务要求 Bearer 令牌，请同时设置该密钥。此后每个请求都会以 `Authorization: Bearer` 携带它，并且不会发送到其他地址：

```yaml title="values.yaml"
selfMonitoring:
  heartbeatUrl: https://oneuptime.com/heartbeat/YOUR_SECRET_KEY
  heartbeatSecret: YOUR_SECRET
```

没有密钥或密钥错误时，这样的项目会响应 `401`，**OneUptime 健康状况** 会指出这一点。

该 URL 中带有监视器的密钥，因此 chart 会像保存上面的密钥一样，把它保存在 Secret 中，OneUptime 的 Pod 从那里读取这两者。要改用您自己的 Secret，请把 URL 放在其中的 `heartbeatUrl` 键下；如果有密钥，就放在 `heartbeatSecret` 键下。然后只需填写该 Secret 的名称：

```yaml title="values.yaml"
selfMonitoring:
  existingSecret:
    name: oneuptime-heartbeat
```

另外，再把一个 HTTP 监视器指向 `https://<host>/status/health`。只要 **OneUptime 健康状况** 上没有需要修复的问题，它就返回 `200`；有需要修复的问题，或者 OneUptime 无法判断时，返回 `503`。它不需要登录，所以只会说 `ok`、`degraded` 或 `unknown`。只要 PostgreSQL、Valkey 和 ClickHouse 有响应，`/status/database`、`/status/global-cache` 和 `/status/analytics-database` 就返回 `200`。

## 故障排除

先在 `kubectl` 能访问集群的电脑上运行 [`diagnose.sh`](#检查你的安装)。它会检查 Pod、数据库、卷、ingress 以及大家打开的地址，然后打印 OneUptime 自己报告的问题，每个都附有修复方法和对应指南的链接：

```bash
bash diagnose.sh
```

Admin Dashboard 会在 **OneUptime 健康状况** 的顶部列出同样的发现，[OneUptime 健康状况](/docs/self-hosted/oneuptime-health)逐一解释它们，并给出确认和修复它们的命令。`helm test my-oneuptime --logs` 会从集群内部向 OneUptime 询问这些发现，无需下载任何东西。

如果还想查看 OneUptime 的每个 Pod 在最近一小时内记录的错误（每一行都带有其 Pod 和时间），请加上 `--logs`。`--since` 可以往前读取更久，`--component` 只读取某个组件的 Pod，例如 nginx 的：

```bash
bash diagnose.sh --logs
bash diagnose.sh --logs --since 6h --component nginx
```

它会读取每个副本和每个容器，包括 init 容器；对于重启过的容器，还会读取重启前的那次运行，其日志会说明它为什么停止。每个组件显示其最近 10 条错误以及错误总数。不用脚本时，`kubectl` 也能读取同样的日志，因为 OneUptime 的每个 Pod 都带有标签 `appname=oneuptime`：

```bash
kubectl logs -l appname=oneuptime --all-containers --prefix --timestamps --since=1h --tail=-1 --ignore-errors | grep -iwE 'error|fatal|exception|panic|failed|unhandled'
```

使用标签时，`kubectl logs` 只读取每个日志的最后 10 行，除非 `--tail=-1` 另有指定；并且会在第一个仍在启动的 Pod 处停止，除非 `--ignore-errors` 另有指定。

### chart 发出的警告

`helm install` 和 `helm upgrade` 结束时会列出 chart 对你的 values 的警告：被拒绝的入站邮件、不再传到缓存的设置、绕过你的 ingress 控制器的第二个入口、无法生效的自动伸缩，等等。它们会在 CI 日志中被滚动淹没，Argo CD 和 Flux 也从不显示它们。chart 还会把它们渲染到 ConfigMap `<release>-chart-findings` 中，由 app Pod 挂载：**OneUptime 健康状况** 会列出每条警告及其修复方法，`diagnose.sh` 也会最先打印它们。

```bash
kubectl get configmap my-oneuptime-chart-findings -o yaml
```

在 Helm values 中修改每条警告指出的值，然后运行 `helm upgrade`，或在 Argo CD 中同步该应用：chart 渲染时不再产生某条警告，它就会消失。当 **OneUptime 健康状况** 说它无法读取这些警告时，请再次运行 `helm upgrade` 或同步，让 chart 重新写入该 ConfigMap。

### Pod 未就绪

```bash
kubectl get pods
kubectl describe pod <pod>
kubectl logs <pod> --previous --tail=200
```

- **Pending：** 没有节点具备 Pod 所请求的 CPU 或内存，或者它的卷声明尚未绑定。`kubectl describe pod` 会说明是哪一种。
- **Running，但未就绪：** 启动时，app、worker、遥测写入器和 ingest 的每个 Pod 都会等待 PostgreSQL 响应，因此 Kubernetes 不会重启它。它的日志会说明等待的原因，例如数据库拒绝的密码。在 Helm values 中修复该行指出的问题，然后运行 `helm upgrade`。没有 Pod 会等待 ClickHouse 或 Valkey：当其中一个没有响应时，Pod 的日志和 **OneUptime Health** 会说明。升级后，新的 Pod 还会等待该版本的迁移：参见 [migrate Job 失败](#migrate-job-失败)。
- **CrashLoopBackOff：** 上一次重启之前那次运行的日志会说明它为什么停止，`diagnose.sh` 会指出该容器、它上一次运行如何结束，以及那次运行日志中的第一行错误。`kubectl describe pod` 中的 `OOMKilled` 表示它需要更多内存：在 Helm values 中它所在的部分调高 `resources.limits.memory`，然后运行 `helm upgrade`。
- **ImagePullBackOff：** 集群无法拉取镜像。请检查它的节点能否访问镜像仓库。

app 的 Pod 在日志中记录的等待内容：

```bash
kubectl logs deployment/my-oneuptime-app | grep "Waiting for"
```

### migrate Job 失败

使用 chart 默认的 `migrate.hook: false` 时，`helm upgrade` 会立即返回：migrate Job 在后台应用新版本的数据库迁移，新的 Pod 会处于未就绪状态等待迁移完成，而旧的 Pod 继续提供服务。使用 `migrate.hook: true` 时，`helm upgrade` 会等待该 Job，并在它失败时失败。`diagnose.sh` 会在该 Job 失败时说明，并附上其日志的末尾，或者在它运行超过 15 分钟时说明。读取它的日志：

```bash
kubectl get jobs -l app=my-oneuptime-migrate
kubectl logs -l app=my-oneuptime-migrate --prefix --tail=-1
```

修复日志指出的问题，然后按照[再次运行迁移](/docs/installation/upgrading#再次运行迁移)中的说明再次运行迁移。

### 地址打不开，或其证书不受信任

`diagnose.sh` 会从集群内部和你的电脑访问大家打开的地址，并说明它发现了什么。然后检查 OneUptime 前面的组件：

```bash
kubectl get ingress,service
kubectl describe certificate -A
```

使用你自己的 ingress 控制器（`ingress.enabled`）时，请检查 Ingress 是否有地址，以及它的 host 是否为你的 `host`。使用 cert-manager 时，`kubectl describe certificate` 会说明证书为什么没有签发或续期。[开启 HTTPS](/docs/installation/self-hosting-guide#开启-https) 介绍了每种方式。

### 卷已满

```bash
kubectl get pvc
kubectl exec my-oneuptime-postgresql-0 -c postgresql -- df -h /var/lib/postgresql/data
kubectl exec my-oneuptime-clickhouse-shard0-0 -c clickhouse -- df -h /var/lib/clickhouse
```

在 Helm values 中调大卷的大小（`postgresql.primary.persistence.size` 或 `clickhouse.persistence.size`），然后运行 `helm upgrade`：在存储类允许的情况下，chart 会原地扩大该声明。OneUptime 健康状况的 **ClickHouse** 页面上的自动清理可以防止 ClickHouse 的磁盘被写满。

### 后台任务不运行

`app` Pod 运行后台任务，除非 `worker.enabled` 把它们移到 `my-oneuptime-worker` Pod 上。没有 Pod 接手某个队列的任务时，呼叫和通知都会等待：

```bash
kubectl get pods -l app=my-oneuptime-worker
kubectl logs deploy/my-oneuptime-worker --tail=200
```

[没有服务器处理队列时](/docs/self-hosted/architecture#没有服务器处理队列时)说明了如何让它们重新被接手。

### 实时更新无法到达浏览器

页面会通过连接到 `/realtime/socket` 的 WebSocket 自行更新；无法打开 WebSocket 时则使用长轮询。chart 的网关会转发这两种方式，并把每个页面的长轮询请求保持在同一个 app Pod 上。在你自己的 ingress 控制器后面时，请检查：

- Ingress 指向网关：除非你设置了 `ingress.serviceName`，否则就是如此；
- 控制器会转发 `Upgrade` 和 `Connection` 请求头：ingress-nginx 和 Traefik 默认就会这样做；
- 控制器保持连接打开的时间超过一分钟。使用 `ingress.className: nginx` 时，chart 会设置 300 秒的超时。对于其他控制器，请在 `ingress.annotations` 中把它的读取和发送超时设为 60 秒以上，然后运行 `helm upgrade`。

**OneUptime 健康状况** 的顶部会从你的浏览器测试实时更新，并说明是什么阻止了它们。

## 后续步骤

:::cards
- [自托管指南](/docs/installation/self-hosting-guide): 从一个空集群到一台能呼叫你的服务器。
- [升级](/docs/installation/upgrading): 每次升级前先备份。
- [备份](/docs/installation/backups): 企业版的定时备份。
- [迁移 OneUptime](/docs/installation/move): 带着你的数据和密钥，从 Docker Compose 或另一个集群迁移过来。
:::
