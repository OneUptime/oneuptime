# 密钥

自托管的 OneUptime 用一个密钥 `ENCRYPTION_SECRET` 加密它存储的凭据。请把它的副本和你的备份放在一起：在没有它的情况下恢复的备份，会把其中的每个凭据都读取为空。本页列出一个安装拥有的每个密钥、它保护什么、更改它会破坏什么，以及如何更改它。

:::cards
- [ENCRYPTION_SECRET](#encryption_secret): 它保护什么，以及在哪里设置。
- [OneUptime 如何检查它](#oneuptime-如何检查它): 数据库中的一段已知文本，每次启动时读取。
- [不匹配时](#当-encryption_secret-与数据库不匹配时): 把它设回写入数据时所用的值。
- [轮换 ENCRYPTION_SECRET](#轮换-encryption_secret): 在 Docker Compose 上只需一条命令，在 Kubernetes 上运行一个 Job。
- [其他密钥](#其他密钥): 集群密钥、探测器和 Runner 的密钥、数据存储密码、VAPID 密钥和 Let's Encrypt 密钥。
:::

## ENCRYPTION_SECRET

`ENCRYPTION_SECRET` 加密 OneUptime 存储的每个凭据：服务器的 SMTP、Twilio 和电子邮件提供商设置，单点登录的客户端密钥，监视器密钥，工作流变量，集成令牌，以及 OneUptime 从 Let's Encrypt 获取的证书的私钥。它也是每个密码哈希的密钥，以及用来查找每个 API、探测器、Runner、代理和摄取密钥的哈希的密钥。

| 安装方式 | 设置位置 |
| --- | --- |
| Docker Compose | `config.env` 中的 `ENCRYPTION_SECRET`。在新安装上，`npm start` 会给它一个随机值。 |
| Kubernetes | Helm values 中的 `encryptionSecret`，或 chart 创建的 `<release>-secrets` Secret 中的 `encryption-secret` 键；对于你自己的 Secret，则是 `externalSecrets.encryptionSecret`。 |

在存储了凭据的安装上，切勿只编辑该值来更改它：那样每个凭据都会读取为空。请改为[轮换它](#轮换-encryption_secret)。

## OneUptime 如何检查它

数据库保存着一段已知文本，它在 OneUptime 首次启动时用 `ENCRYPTION_SECRET` 加密。每次启动都会读取它，只需一次解密：

- **解密成功**：没有什么要说的。
- **解密失败**：OneUptime 不会启动，因此不会用错误的密钥写入任何内容。它的日志会说明原因，在除 `OFF` 以外的任何 `LOG_LEVEL` 下都只占一行，`npm run doctor` 和 `diagnose.sh` 也会说明。

如果安装运行过此检查出现之前的版本，它还没有已知文本。它的首次启动会改为读取它所存储的凭据的一个样本，并且只有当其中每一个都能用 `ENCRYPTION_SECRET` 解密时才写入已知文本。如果不能，Admin Dashboard 的 **OneUptime 健康状况** 页面和日志会说明 `ENCRYPTION_SECRET` 不是正确的密钥，而 OneUptime 仍会启动。

`npm run restore` 在做出任何更改之前会以同样的方式检查备份；企业版的恢复功能在恢复用另一个 `ENCRYPTION_SECRET` 创建的备份之前，会要求你勾选一个复选框。

## 当 ENCRYPTION_SECRET 与数据库不匹配时

OneUptime 会显示：

> ENCRYPTION_SECRET 不是此数据库加密时所用的密钥：已存储的凭据读取为空，密码登录失败，API、探测器和摄取密钥都不匹配。

当 `ENCRYPTION_SECRET` 在数据写入之后发生了变化时，就会出现这种情况：带着新的 `config.env` 迁移到新服务器、把备份恢复到另一个安装上、Helm 重新安装时创建了新的 `<release>-secrets` Secret，或者输入错误。

:::steps
### 找到写入数据时所用的值

在你备份的 `config.env` 中、你的密钥存储中，或者写入该数据的 release 的 Secret 中查找：

```bash
kubectl get secret <release>-secrets -n <namespace> -o jsonpath='{.data.encryption-secret}' | base64 -d
```

在[独立快速开始](/docs/installation/docker-compose#独立快速开始无需克隆无需-nodejs)上，如果它的 `.env` 设置过 `ENCRYPTION_SECRET`，就在你对该 `.env` 的备份中查找；否则在 `oneuptime-secrets.tar` 中查找，它是快速开始存放密钥的 `server-secrets` 卷的[备份](/docs/installation/docker-compose#备份快速开始)。下面的命令从备份中打印出它：

```bash
tar -x -O -f oneuptime-secrets.tar oneuptime-secrets/ENCRYPTION_SECRET
```

### 把 ENCRYPTION_SECRET 设回该值

在 Docker Compose 上，把它写入 `config.env` 并运行 `npm start`。在 Kubernetes 上，把 `encryptionSecret`（或你提供给 chart 的 Secret）设为该值，然后运行 `helm upgrade`。当 `ENCRYPTION_SECRET_FILE` 指定了一个文件时，OneUptime 会改为从该文件读取密钥，而且只在启动时读取：把该值放进那个文件，或放进该文件所来自的密钥存储，然后重启 OneUptime（`npm start`，或 `kubectl rollout restart deployment -n <namespace>`）。

在独立快速开始上，把它写入 `compose.quickstart.yml` 旁边的 `.env` 中的 `ENCRYPTION_SECRET`，然后运行 `docker compose -f compose.quickstart.yml up -d --force-recreate app ingress`：它的 `init-secrets` 会在 OneUptime 启动前把它写入 `server-secrets` 卷。
:::

没有该值，存储的凭据就无法读回。如果仍要用现有的密钥启动 OneUptime，请设置 `ALLOW_ENCRYPTION_SECRET_MISMATCH=true`：在 Docker Compose 上写入 `config.env`，在 Kubernetes 上写入 chart 的 `extraEnv`：

```yaml title="values.yaml"
extraEnv:
  - name: ALLOW_ENCRYPTION_SECRET_MISMATCH
    value: "true"
```

在独立快速开始上，在 `compose.quickstart.yml` 旁边的 `.env` 中设置 `ALLOW_ENCRYPTION_SECRET_MISMATCH=true`，然后运行 `docker compose -f compose.quickstart.yml up -d`。

OneUptime 随后会启动，每次启动时都说明密钥不匹配，并从此用现有的密钥加密它写入的内容。请重新输入每个存储的凭据，并创建新的 API、探测器和摄取密钥。`ENCRYPTION_SECRET` 正确之后，请去掉该设置：在两个密钥下混合存放的值，比只用其中任何一个密钥的值都更难恢复。 如果写入数据时所用的密钥已永久丢失，请改为用一个刻意的步骤收尾：把 OneUptime 现有的密钥设为数据库的密钥。该步骤会要求你输入 `adopt`，用该密钥写入数据库的密钥校验值，使 OneUptime 在每次启动时重新检查它，并按表、列和行列出仍无法用它解密的存储值：这些就是需要重新输入的凭据。然后去掉该设置，**OneUptime 健康状况** 中的 **加密密钥** 发现就会消失：

:::tabs
@tab Docker Compose
在安装 OneUptime 的文件夹中，先查看它列出的内容，再把该密钥设为数据库的密钥：

```bash
npm run adopt-encryption-secret
npm run adopt-encryption-secret -- --apply
```

然后从 `config.env` 中去掉 `ALLOW_ENCRYPTION_SECRET_MISMATCH`，并运行 `npm start`。
@tab Kubernetes
在该发现上点击 **采用 ENCRYPTION_SECRET**。在大型数据库上，它的列表可能在 20 秒后停止：在 app Pod 中试运行会列出每个值，且不做任何更改：

```bash
kubectl exec deploy/<release>-app -n <namespace> -- oneuptime adopt-encryption-secret --database-only
```

然后从 `extraEnv` 中去掉 `ALLOW_ENCRYPTION_SECRET_MISMATCH`，并运行 `helm upgrade`。
:::

在独立快速开始上，在该发现上点击 **采用 ENCRYPTION_SECRET**，然后从 `compose.quickstart.yml` 旁边的 `.env` 中去掉 `ALLOW_ENCRYPTION_SECRET_MISMATCH`，并运行 `docker compose -f compose.quickstart.yml up -d`。

## 轮换 ENCRYPTION_SECRET

当 `ENCRYPTION_SECRET` 仍是 `config.example.env` 随附的占位值，或者可能已经泄露时，请轮换它。轮换会让 OneUptime 以新密钥作为 `ENCRYPTION_SECRET`、以旧密钥作为 `ENCRYPTION_SECRET_PREVIOUS` 运行，然后用新密钥重新加密每个存储的值：

- 设置了 `ENCRYPTION_SECRET_PREVIOUS` 期间，OneUptime 能读取用任一密钥加密的内容，但只用新密钥写入，因此它在整个过程中保持运行，期间重启的 Pod 也能读取所有内容。
- 每个存储的凭据都用写入它的密钥解密，然后重新加密，逐表进行，每次处理一小批。探测器、Runner、代理、摄取、监视器和工作流密钥的查找哈希会根据这些密钥本身重新生成，因此它们会继续有效。
- 密码、API 密钥、主 API 密钥、SCIM bearer 令牌和封禁列表源的密钥只以用该密钥计算出的哈希形式保存，从不保存其原文，因此无法重新加密。设置了 `ENCRYPTION_SECRET_PREVIOUS` 期间，它们仍然有效，并会在第一次被使用时用新密钥重新计算哈希。
- 每个用户都会被登出，因为登录令牌是用 `ENCRYPTION_SECRET` 签名的，而且每个双因素身份验证备用代码都会失效：用户需要重新登录并生成新的备用代码。已经发送的密码重置链接和验证链接也会失效。
- 异常、安全检测，以及私有事件和警报所开启的片段，是按用 `ENCRYPTION_SECRET` 生成的指纹分组的：轮换之后到达的会开始新的分组，而不会并入之前的分组。搜索某个最终用户的会话回放时，只有在设置了 `ENCRYPTION_SECRET_PREVIOUS` 期间，才能找到轮换之前录制的会话。按用户的擦除请求会擦除此人在轮换之前和之后的会话，无论请求中给出的是此人的哪个键。
- 轮换之前生成的备份只能用旧密钥恢复。请把旧密钥和这些备份放在一起。

试运行不会更改任何内容：它统计保存加密值的行数，检查其中的一个样本能否用旧密钥解密，并列出尚未重新计算哈希的 API 密钥和 SCIM 令牌，以及有多少用户自那以后还没有登录过。无论因何原因中途停止的轮换，都以同样的方式再次运行，它会接着进行：已经重新加密的内容可以用新密钥读取，会保持原样。

:::tabs
@tab Docker Compose
:::steps
### 查看一次轮换会做什么

在安装 OneUptime 的文件夹中：

```bash
npm run rotate-encryption-secret
```

如果 `ENCRYPTION_SECRET` 不是数据库加密时所用的密钥，它会停止，不做任何更改。

### 用一条命令轮换

```bash
npm run rotate-encryption-secret -- --apply
```

它在开始之前会先询问你。然后它会在 `config.env` 旁边复制一份，为 `ENCRYPTION_SECRET` 设置一个新的随机值，把旧值赋给 `ENCRYPTION_SECRET_PREVIOUS`，用这两个密钥重启 OneUptime，并用新密钥重新加密每个存储的值。

When `ENCRYPTION_SECRET` is read from a file (`ENCRYPTION_SECRET_FILE`), `npm run rotate-encryption-secret -- --apply` changes nothing and prints the steps to rotate it without putting either key in `config.env`: copy the current key into a second secret file, mount it for the app, set `ENCRYPTION_SECRET_PREVIOUS_FILE` in `config.env` to its path, put a new key (`openssl rand -hex 32`) in the file `ENCRYPTION_SECRET_FILE` names, then run `npm run rotate-encryption-secret -- --apply` again. When the rotation has no API keys or SCIM tokens left to hash again, remove `ENCRYPTION_SECRET_PREVIOUS_FILE` from `config.env`, remove the old key file, and run `npm start`.

### 从 config.env 中去掉旧密钥

不时再次运行 `npm run rotate-encryption-secret`。当它不再列出任何需要重新计算哈希的 API 密钥或 SCIM 令牌，或者你已经为它列出的那些创建了新的之后，从 `config.env` 中去掉 `ENCRYPTION_SECRET_PREVIOUS` 并运行 `npm start`。到那时还没有登录过的用户，需要重置密码后再登录。在轮换完成之前，OneUptime 没有旧密钥就不会启动：请把它放回去，然后再次运行轮换。
:::
@tab Kubernetes
:::steps
### 把旧密钥保存在 Secret 中

把该 release 运行时使用的值复制到一个单独的 Secret 中。使用 chart 自己的 Secret 时：

```bash
kubectl create secret generic oneuptime-encryption-secret-previous -n <namespace> \
  --from-literal=encryption-secret="$(kubectl get secret <release>-secrets -n <namespace> -o jsonpath='{.data.encryption-secret}' | base64 -d)"
```

With the key in a file that `ENCRYPTION_SECRET_FILE` names (for example, mounted from a Secrets Store CSI volume), you do not need to copy the old key into a Kubernetes Secret: store the old key in a second file in the same secret store (such as `/mnt/secrets/encryption-secret-previous`) and point `encryptionSecretRotation.previousSecret.file` at it in the next step.

### 用两个密钥运行 Pod

设置新密钥（`encryptionSecret`，或 `externalSecrets.encryptionSecret` 所指定的 Secret），指定旧密钥，然后升级：

```yaml title="values.yaml"
encryptionSecret: <the new key, from openssl rand -hex 32>
encryptionSecretRotation:
  previousSecret:
    existingSecret:
      name: oneuptime-encryption-secret-previous
      passwordKey: encryption-secret
```

等待每个 Pod 都运行新的 release：仍然只用旧密钥运行的 Pod 写入的值，轮换必须重新找出来。

With the key in a file, which wins over `encryptionSecret`, leave `encryptionSecret` as it is: point `encryptionSecretRotation.previousSecret.file` at the mounted file holding the old key (which sets `ENCRYPTION_SECRET_PREVIOUS_FILE`, keeping the old key out of Kubernetes Secrets), upgrade, and wait for every pod to run the new release. Then put the new key in the file's secret store, and restart the pods, which read the file only as they start: `kubectl rollout restart deployment -n <namespace>`. The rotation Job mounts the same chart-wide volumes and reads both files:

```yaml title="values.yaml"
encryptionSecretRotation:
  previousSecret:
    file: /mnt/secrets/encryption-secret-previous
```

### 运行轮换 Job

使用 `encryptionSecretRotation.runJob: true` 再升级一次。`<release>-rotate-encryption-secret-<revision>` Job 会用新密钥重新加密每个存储的值。它的日志会说明它做了什么，并列出尚未重新计算哈希的 API 密钥和 SCIM 令牌：

```bash
kubectl logs job/<release>-rotate-encryption-secret-<revision> -n <namespace>
```

如果它失败了，请再次升级以重新运行它：它会接着进行。

### 从 release 中去掉旧密钥

当 Job 的日志（或之后再次运行它的日志）不再列出任何需要重新计算哈希的 API 密钥或 SCIM 令牌时，把 `runJob` 设回 `false`，清空 `encryptionSecretRotation.previousSecret`，然后升级。在轮换完成之前，Pod 没有旧密钥就不会启动。
:::
:::

## 其他密钥

这些密钥都不加密 OneUptime 存储的内容，因此每个都可以只通过更改设置来更改，代价如下文所述。

当 `ONEUPTIME_SECRET` 或 `REGISTER_PROBE_KEY` 未设置或仍是 OneUptime 存储库随附的值，或者某个数据存储密码仍是这样的值时，Admin Dashboard 的 **OneUptime 健康状况** 页面会指出这一点，只写出设置的名称，从不显示它的值。

### ONEUPTIME_SECRET

OneUptime 自己的各个服务彼此出示的集群密钥。在 Docker Compose 上，在 `config.env` 中设置一个新值并运行 `npm start`，它会用新值重新创建每个容器。在 Kubernetes 上，设置 `oneuptimeSecret`（或 `externalSecrets.oneuptimeSecret`）并升级：在每个 Pod 都运行新的 release 之前，旧 Pod 与新 Pod 之间的调用会被拒绝。

### REGISTER_PROBE_KEY

探测器注册为全局探测器时出示的密钥。已经注册的探测器会继续工作。你在安装之外运行的探测器从此要用新值注册：请也在那里设置它。在 Docker Compose 上，在 `config.env` 中设置它并运行 `npm start`；在 Kubernetes 上，设置 `registerProbeKey`（或 `externalSecrets.registerProbeKey`）并升级。

### 探测器和 Runner 的密钥

自带的全局探测器和 Runner 出示 `GLOBAL_PROBE_1_KEY`、`GLOBAL_PROBE_2_KEY` 和 `GLOBAL_RUNNER_KEY`，并在每次启动时用它们重新注册：在 `config.env` 中设置新值并运行 `npm start`，监控不会中断。添加到项目中的探测器或 Runner 拥有一个由 OneUptime 生成的密钥：探测器页面上的 **重置探测器密钥** 按钮或 Runner 页面上的 **重置 Runbook 代理密钥** 按钮会生成一个新密钥，然后你把它交给该探测器或 Runner。轮换 `ENCRYPTION_SECRET` 会让这些密钥全部继续有效。

### 数据存储密码

`DATABASE_PASSWORD` 是 PostgreSQL 的密码，PostgreSQL 只在创建数据库时采用它：先在 PostgreSQL 中更改密码（`ALTER USER`），然后在 `config.env` 中设置相同的值并运行 `npm start`。Docker Compose 运行的 ClickHouse 和 Valkey 在每次启动时都会采用 `CLICKHOUSE_PASSWORD` 和 `VALKEY_PASSWORD`，因此在 `config.env` 中设置新值并运行 `npm start` 就够了，ClickHouse 会保留它的数据。对于不由 OneUptime 运行的数据存储，先在管理它的地方设置新密码，然后再在 OneUptime 的设置或你的 Helm values 中设置。

### VAPID 密钥

`VAPID_PUBLIC_KEY` 和 `VAPID_PRIVATE_KEY`（chart 的 `vapid` 值）用于签名浏览器推送通知。换成新的一对密钥后，用旧密钥订阅的每个浏览器都会停止接收：用户需要重新开启浏览器通知。请同时设置这两个值，然后运行 `npm start` 或升级。

### Let's Encrypt 账户密钥

`LETS_ENCRYPT_ACCOUNT_KEY`（chart 的 `letsEncrypt.accountKey` 或 `letsEncrypt.existingSecret`）是 OneUptime 为自定义域名申请证书时所用的账户。留空时，OneUptime 会创建一个，并用 `ENCRYPTION_SECRET` 加密存储。新密钥就是新账户：已经签发的证书会继续有效，续期则用新账户申请。
