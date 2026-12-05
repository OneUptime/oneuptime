# Kubernetes 和 Helm

使用 Helm chart 在你自己的 Kubernetes 集群上运行 OneUptime。这个页面由你的 OneUptime 服务器自己提供，所以不连互联网也能打开，并且描述的是你运行的版本的 chart。chart 接受的每个值都在 chart 自己的文档里，见 [Artifact Hub](https://artifacthub.io/packages/helm/oneuptime/oneuptime)。

:::cards
- [安装 chart](#安装-chart): 一个值文件和两条命令。
- [备份你的数据](#备份你的数据): 把 PostgreSQL 和 ClickHouse 备份到集群之外的存储。
- [保管你的密钥](#保管你的密钥): 没有它们就读不了你的备份。
- [Troubleshooting](#troubleshooting): What diagnose.sh and the pods' logs say when something does not work.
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

To check it from inside the cluster, run `helm test my-oneuptime --logs`. It asks OneUptime what is wrong with itself, such as a database it cannot reach or a migration that failed, and prints each problem with its fix. The setup steps a new server still has open, such as email and HTTPS, are listed and do not fail it.

### Create the admin account

The first account on a new server becomes its master admin, and only the sign-up link that holds the server's setup token can create it. The chart keeps the token in the `my-oneuptime-secrets` Secret, and `helm install` prints the command that prints the link:

```bash
echo "http://oneuptime.example.com/accounts/register?setup=$(kubectl get secret my-oneuptime-secrets -o jsonpath='{.data.setup-token}' | base64 -d)"
```

To have OneUptime create the account as it starts, with no browser, put its password in a Secret and name it in `values.yaml`:

```bash
kubectl create secret generic oneuptime-first-admin --from-literal=password='<15 to 100 characters>'
```

```yaml title="values.yaml"
firstAdmin:
  email: you@example.com
  existingSecret:
    name: oneuptime-first-admin
```

Once the server has an account, neither is used, and you can delete that Secret. To have sign-up off from the first start, so that only people invited to a project can create an account, also set `disableSignup: true`. OneUptime reads it once, while the server is new: from then on, **Let people sign up** under **Settings > Authentication** in the Admin Dashboard decides.

### Check your installation

When something does not work, run `diagnose.sh` on a computer whose `kubectl` reaches the cluster. It checks a Helm install as the doctor checks Docker Compose: every pod and why one does not start, an upgrade that is stuck, PostgreSQL, ClickHouse and Valkey, what OneUptime says is wrong with itself, the address people open and its certificate, and the ingress. It only reads, and it ends with what it found, worst first, each with its fix. Every OneUptime serves the script of its own release:

```bash
curl -fsSL http://oneuptime.example.com/install/diagnose -o diagnose.sh
bash diagnose.sh
```

It finds the release and its namespace itself; name them with `--namespace` and `--release` when it cannot. While OneUptime does not answer, download the script from `https://oneuptime.com/install/diagnose`, the latest release's, which checks earlier releases too. It exits with `1` when something needs fixing, and with `2` when it could not run a check.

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

OneUptime 看不到在它之外做的备份。你的备份运行起来后，请在 Admin Dashboard 的 **服务器设置** 页面上，点击备份一项的 **此服务器已有备份**。 [Disaster Recovery](/docs/installation/disaster-recovery) says how much each way can lose, and how to rehearse a restore.

## 保管你的密钥

OneUptime 加密的内容，只能用加密时所用的 `encryptionSecret` 读取。请在 `values.yaml` 中自己设置 `oneuptimeSecret` 和 `encryptionSecret`，这样升级不会替换它们，并把一份副本和备份一起保存在集群之外：

```yaml title="values.yaml"
oneuptimeSecret: <random string>
encryptionSecret: <random string>
```

## Troubleshooting

Start with [`diagnose.sh`](#check-your-installation): it names most problems, each with its fix. To see the errors each of OneUptime's pods logged in the last hour too, each line with its pod and its time, add `--logs`. `--since` reads further back, and `--component` reads one component's pods, such as nginx's:

```bash
bash diagnose.sh --logs
bash diagnose.sh --logs --since 6h --component nginx
```

It reads every replica and every container, init containers too, and for a container that restarted, the run before the restart, whose log says why it stopped. Each component shows its last 10 errors and how many there were. Without the script, `kubectl` reads the same logs, as every pod of OneUptime carries the label `appname=oneuptime`:

```bash
kubectl logs -l appname=oneuptime --all-containers --prefix --timestamps --since=1h --tail=-1 --ignore-errors | grep -iwE 'error|fatal|exception|panic|failed|unhandled'
```

With a label, `kubectl logs` reads only the last 10 lines of each log unless `--tail=-1` says otherwise, and stops at the first pod still starting unless `--ignore-errors` says otherwise.

:::details A pod is not ready, and its log says what it waits for
As it starts, each pod of the app, the workers, the telemetry writer and ingest waits until PostgreSQL, Valkey and ClickHouse answer, so Kubernetes does not restart it. Its log says which one it waits for and why, such as a password the database refuses:

```bash
kubectl logs deployment/my-oneuptime-app | grep "Waiting for"
```

Fix what the line names in `values.yaml`, then run `helm upgrade`.
:::

:::details A pod restarts again and again
`kubectl get pods` shows how often each pod restarted. The log of the run before the last restart says why it stopped:

```bash
kubectl logs <pod> --previous
```

`diagnose.sh` names a container in a crash loop, how its last run ended and the first error line of that run's log.
:::

:::details helm upgrade returned, but the new pods are not ready
With the chart's default `migrate.hook: false`, `helm upgrade` returns at once: the migrate Job applies the new release's database migrations in the background, and the new pods wait for them, not ready, while the old pods keep serving. `diagnose.sh` says when the Job failed, with the end of its log, or has run for more than 15 minutes.
:::

## 后续步骤

:::cards
- [自托管指南](/docs/installation/self-hosting-guide): 从一个空集群到一台能呼叫你的服务器。
- [升级](/docs/installation/upgrading): 每次升级前先备份。
- [备份](/docs/installation/backups): 企业版的定时备份。
- [Move OneUptime](/docs/installation/move): From Docker Compose or another cluster, with your data and your keys.
:::
