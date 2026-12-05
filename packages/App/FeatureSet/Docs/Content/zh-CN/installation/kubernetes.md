# Kubernetes 和 Helm

使用 Helm chart 在你自己的 Kubernetes 集群上运行 OneUptime。这个页面由你的 OneUptime 服务器自己提供，所以不连互联网也能打开，并且描述的是你运行的版本的 chart。chart 接受的每个值都在 chart 自己的文档里，见 [Artifact Hub](https://artifacthub.io/packages/helm/oneuptime/oneuptime)。

:::cards
- [安装 chart](#安装-chart): 一个值文件和两条命令。
- [备份你的数据](#备份你的数据): 把 PostgreSQL 和 ClickHouse 备份到集群之外的存储。
- [保管你的密钥](#保管你的密钥): 没有它们就读不了你的备份。
- [从外部监控 OneUptime](#从外部监控-oneuptime): 它停止时，从别处得知。
:::

## 安装 chart

创建一个 `values.yaml`，写上大家将使用的域名或 IP 地址，不要带 `http://`：

```yaml title="values.yaml"
host: oneuptime.example.com
```

然后安装 chart：

```bash
helm repo add oneuptime https://helm-chart.oneuptime.com/
helm install my-oneuptime oneuptime/oneuptime -f values.yaml
```

**已生效的标志：** `kubectl get pods` 显示每个 Pod 都是 `Running`，并且该地址能打开 OneUptime。接下来的步骤见[自托管指南](/docs/installation/self-hosting-guide)：HTTPS、管理员账号，以及邮件、短信和电话。

要在集群内部检查，运行 `helm test my-oneuptime --logs`。它会询问 OneUptime 自身出了什么问题，例如连不上的数据库或失败的迁移，并把每个问题连同修复方法一起打印出来。新服务器还没完成的设置步骤，例如邮件和 HTTPS，会被列出，但不会让测试失败。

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

按上面的计划，PostgreSQL 每天 03:00 备份一次。CloudNativePG 不会删除旧的卷快照，不再需要的请自己删除。

### 告诉 OneUptime 你的备份情况

OneUptime cannot see your snapshots unless they tell it. Have your backup tool run this command each time a backup finishes, with `failed` in place of `succeeded` for one that failed:

```bash
kubectl exec deploy/my-oneuptime-app -- node scripts/backup-check-in.js succeeded
```

The command runs in the OneUptime app pod, which holds the cluster key, and tells OneUptime that a backup finished just then. Run it wherever `kubectl` reaches your cluster.

The command can also say how big the backup was, with `--size-bytes`, and when it finished, with `--finished-at`, such as `--finished-at 2026-12-04T03:00:00Z`. Without `--finished-at`, OneUptime takes the time the command runs.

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
                  - node
                  - /usr/src/app/scripts/backup-check-in.js
                  - succeeded
                onError: Continue
```

With any other tool, end the script that runs your backups with the command, so that a failed backup says so too:

```bash
if <your backup command>; then outcome=succeeded; else outcome=failed; fi
kubectl exec deploy/my-oneuptime-app -- node scripts/backup-check-in.js "$outcome"
```

If your backups cannot run the command, click **This server is backed up** on the Backups item instead, and OneUptime takes your word for it.

## 保管你的密钥

OneUptime 加密的内容，只能用加密时所用的 `encryptionSecret` 读取。请在 `values.yaml` 中自己设置 `oneuptimeSecret` 和 `encryptionSecret`，这样升级不会替换它们，并把一份副本和备份一起保存在集群之外：

```yaml title="values.yaml"
oneuptimeSecret: <random string>
encryptionSecret: <random string>
```

## 从外部监控 OneUptime

OneUptime 会在它的邮件、探测器或数据库出故障时通知主管理员，但它是从内部发出通知的。当集群、PostgreSQL、Valkey 或 worker Pod 停止时，内部的任何东西都无法通知任何人。所以也要从别处监控它：从 OneUptime Cloud、从另一个 OneUptime，或者从任何可用性监控服务。

发送心跳：OneUptime 在运行良好时每分钟发送的一个请求，也就是在 PostgreSQL、ClickHouse 和 Valkey 都有响应、并且有服务器在接手它的后台任务的时候。在 OneUptime Cloud 或另一个 OneUptime 上，[创建一个入站请求监视器](/docs/monitor/incoming-request-monitor#创建入站请求监视器)，让它在没有请求到来时变为离线，做法见 [ping 停止时告警](/docs/monitor/incoming-request-monitor#10-分钟内没有心跳则标记为离线死人开关)。把它的心跳 URL 放进 `values.yaml`，然后应用这次更改：

```yaml title="values.yaml"
selfMonitoring:
  heartbeatUrl: https://oneuptime.com/heartbeat/YOUR_SECRET_KEY
```

```bash
helm upgrade my-oneuptime oneuptime/oneuptime -f values.yaml
```

每个请求都是一个带着 OneUptime 版本的 POST，除此之外什么都没有。Admin Dashboard 中 **OneUptime 健康状况** 的顶部会显示最近一次发送的时间，以及该 URL 的响应。

另外，再把一个 HTTP 监视器指向 `https://<host>/status/health`。只要 **OneUptime 健康状况** 上没有需要修复的问题，它就返回 `200`；有需要修复的问题，或者 OneUptime 无法判断时，返回 `503`。它不需要登录，所以只会说 `ok`、`degraded` 或 `unknown`。只要 PostgreSQL、Valkey 和 ClickHouse 有响应，`/status/database`、`/status/global-cache` 和 `/status/analytics-database` 就返回 `200`。

## 后续步骤

:::cards
- [自托管指南](/docs/installation/self-hosting-guide): 从一个空集群到一台能呼叫你的服务器。
- [升级](/docs/installation/upgrading): 每次升级前先备份。
- [备份](/docs/installation/backups): 企业版的定时备份。
:::
