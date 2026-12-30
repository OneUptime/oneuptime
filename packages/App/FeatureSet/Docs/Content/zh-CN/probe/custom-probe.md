# 自定义探测器

自定义探测器是在你自己的网络中运行的小型代理。它检查你添加了它的监视器（例如内部网站、API 和防火墙后的服务器），并把结果发送到 OneUptime。它只通过 HTTPS 建立出站连接，因此你的网络中无需有任何东西接受来自互联网的连接。如需在探测器、代理、收集器和 Runner 之间做选择，请参阅 [该用哪一个？](/docs/introduction/which-one#探测器代理收集器还是-runner)。

:::cards
- [工作原理](#工作原理): 探测器做什么，以及 OneUptime 如何知道它在运行。
- [安装探测器](#安装探测器): 在 OneUptime 中创建，用 Docker、Docker Compose 或 Kubernetes 运行，并把它添加到监视器。
- [环境变量](#环境变量): 探测器读取的每个设置及其默认值。
- [诊断已断开的探测器](#诊断已断开的探测器): 找出探测器发往 OneUptime 的请求卡在哪里。
:::

## 工作原理

```mermaid title="自定义探测器做什么"
sequenceDiagram
    participant P as 自定义探测器
    participant O as OneUptime
    P->>O: 我在运行<br/>（每分钟）
    P->>O: 我的哪些监视器<br/>到期了?
    O-->>P: 要检查的监视器
    Note over P: 在你的网络中<br/>逐个检查
    P->>O: 发送结果
    Note over O: 更新状态，<br/>打开事件或告警
```

- **探测器向外连接。** 每个请求都从探测器通过 HTTPS 发往 `ONEUPTIME_URL`。网络外部无需访问探测器。
- **它只检查自己的监视器。** 探测器向 OneUptime 询问添加了它的监视器，在每个监视器到期时进行检查，并把结果发回。监视器的状态是否改变，由 OneUptime 根据结果决定。
- **OneUptime 留意它是否在运行。** 探测器的每个请求都算作存活信号，探测器至少每分钟发送一次。大约三分钟内没有任何请求时，探测器显示 **已断开** ，并通知它的所有者。没有所有者的探测器会通知项目所有者。如需像对待任何故障一样收到告警，并在恢复前只保留一个事件，请添加 [探测器状态监控](/docs/monitor/probe-status-monitor)：在探测器页面上点击 **监控此探测器** 即可创建。

## 开始之前

- **在 OneUptime Cloud 上需要 Growth 套餐。** 创建探测器需要它。自托管安装没有套餐限制。
- **创建探测器的权限。** 项目所有者、项目管理员和项目成员拥有此权限，角色允许创建探测器的任何人也有。
- **要监控的网络中的一台机器。** 它需要 Docker、Docker Compose 或 Kubernetes，一条通往探测器要检查的服务的路由，以及到 `ONEUPTIME_URL` 的出站 HTTPS。到互联网的出站 HTTPS 是可选的：请参阅[探测器失去互联网访问时](#探测器失去互联网访问时)。

## 安装探测器

:::steps
### 创建探测器

打开 **监视器 → 设置 → 探测器** ，点击 **创建探测器** 。填写 **名称** 和 **描述** ：两者都必填。 **更多字段** 中有 **探测器徽标** 、 **添加到新监视器** （让每个新监视器一开始就选中此探测器）以及 **标签** 。

在自托管的 OneUptime 上，主管理员可以改为在 Admin Dashboard 的 **设置 > 全局探测器** 下创建一个全局探测器，供每个项目使用。在那里，**更多字段** 下的 **添加到新监视器** 默认开启：新监视器一开始就会选中该探测器，除非某个项目在这个页面上关闭了 **将全局探测器添加到新监视器**。要把探测器加到已有的监视器上，请在它的菜单中选择 **添加到现有监视器**，它会在添加探测器之前说明涉及多少个监视器。它会把探测器添加到每个由探测器检查的监视器上，但不包括那些项目中的监视器，也不包括为网络设备创建的监视器，后者保留其设备的探测器。被人移除过该探测器的监视器会重新获得它。

### 复制它的 ID 和密钥

探测器需要 ID 和密钥才能连接。要复制它们，在 **自定义探测器** 表中打开探测器的菜单，选择 **显示 ID 和密钥** 。能看到该表的人都可以复制探测器的 ID；只有项目所有者和项目管理员能看到密钥，他们看到的是 **显示 ID 和密钥** ，其他人看到的是 **显示 ID** 。

项目所有者和项目管理员也可以点击探测器：其页面上的 **Set up your Custom Probe** 卡片会显示已填好 ID 和密钥的 Docker 命令。

### 运行探测器

在选好的机器上，用探测器的 ID 和密钥运行它。如果你自托管 OneUptime，请把 `ONEUPTIME_URL` 设为你的安装地址，而不是 `https://oneuptime.com`。

每个 OneUptime 都提供其自身发布版本的安装脚本：下面的命令从 `https://oneuptime.com` 下载它，因此在自托管的 OneUptime 上请把这个地址替换为你的 URL。安装脚本会先保存为 `install.sh`，方便你在运行前先阅读它。

:::tabs
@tab Docker
```bash
docker run --name oneuptime-probe --network host --restart unless-stopped \
  -e PROBE_KEY=<probe-key> \
  -e PROBE_ID=<probe-id> \
  -e ONEUPTIME_URL=https://oneuptime.com \
  -e PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=false \
  -d oneuptime/probe:{{PROBE_IMAGE_TAG}}
```
@tab Docker Compose
```yaml title="docker-compose.yml"
services:
  oneuptime-probe:
    image: oneuptime/probe:{{PROBE_IMAGE_TAG}}
    container_name: oneuptime-probe
    environment:
      - PROBE_KEY=<probe-key>
      - PROBE_ID=<probe-id>
      - ONEUPTIME_URL=https://oneuptime.com
      - PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=false
    network_mode: host
    restart: unless-stopped
```

然后用 `docker compose up -d` 启动它。
@tab Kubernetes
先把探测器的密钥放进一个 Secret，这样 Deployment 就不会包含它：

```bash
kubectl create secret generic oneuptime-probe --from-literal=PROBE_KEY=<probe-key>
```

```yaml title="oneuptime-probe.yaml"
apiVersion: apps/v1
kind: Deployment
metadata:
  name: oneuptime-probe
spec:
  selector:
    matchLabels:
      app: oneuptime-probe
  template:
    metadata:
      labels:
        app: oneuptime-probe
    spec:
      enableServiceLinks: false
      containers:
        - name: oneuptime-probe
          image: oneuptime/probe:{{PROBE_IMAGE_TAG}}
          env:
            - name: PROBE_KEY
              valueFrom:
                secretKeyRef:
                  name: oneuptime-probe
                  key: PROBE_KEY
            - name: PROBE_ID
              value: "<probe-id>"
            - name: ONEUPTIME_URL
              value: "https://oneuptime.com"
            - name: PROBE_HOST_IP_ADDRESSES
              valueFrom:
                fieldRef:
                  fieldPath: status.hostIPs
          resources:
            requests:
              memory: 512Mi
            limits:
              memory: 2Gi
          livenessProbe:
            httpGet:
              path: /status/live
              port: 3874
            initialDelaySeconds: 30
            periodSeconds: 15
          readinessProbe:
            httpGet:
              path: /status/ready
              port: 3874
            periodSeconds: 10
```

然后用 `kubectl apply -f oneuptime-probe.yaml` 应用它。
@tab install.sh
```bash
curl -fsSL https://oneuptime.com/install/probe -o install.sh
ONEUPTIME_URL=https://oneuptime.com \
  PROBE_ID=<probe-id> \
  PROBE_KEY=<probe-key> \
  bash install.sh
```
:::

主机网络（`--network host`、`network_mode: host`）让探测器使用主机自身的网络，包括 IPv6。在不使用主机网络运行之前，请先阅读 [监控 IPv6 目标](#监控-ipv6-目标)。

每种部署方式都会在探测器崩溃后以及其主机重启后再次启动它：Docker 和 Docker Compose 使用 `unless-stopped` 重启策略（安装脚本也会设置它），Kubernetes 则由其 Deployment 负责。用不带 `--restart` 的旧命令启动的探测器在重启后会保持停止状态：请用 `docker update --restart unless-stopped oneuptime-probe` 为它设置该策略。

每种部署方式都从此 OneUptime 运行的版本的镜像 `oneuptime/probe:{{PROBE_IMAGE_TAG}}` 启动探测器，安装脚本和探测器页面上的命令也是如此，因此探测器能运行 OneUptime 交给它的每一项检查。这些文档写明的是提供它们的 OneUptime 的版本：在自托管的 OneUptime 上，请在那里打开这些文档，或从探测器页面复制命令。

不使用主机网络时，例如上面的 Kubernetes Deployment，或 Docker 的桥接网络，探测器的检查会从主机自身的地址离开机器，而探测器在容器内看不到这个地址。`PROBE_HOST_IP_ADDRESSES` 把这个地址告诉它，使 [安全事件](/docs/telemetry/security-events) 能把探测器的轮询、发现和监控检查认作它自己的工作。Kubernetes Deployment 从 `status.hostIPs` 设置它，其中包含双栈节点的两个地址；在早于 1.29 的 Kubernetes 上，请使用 `status.hostIP`。在 Docker 桥接网络上，请自行提供主机的地址，例如 `-e PROBE_HOST_IP_ADDRESSES=192.168.1.20`。

Kubernetes Deployment 还设置了 `enableServiceLinks: false`。否则 Kubernetes 会为其命名空间中的每个 Service 给探测器一个变量，名为 `redis`、`database` 或 `clickhouse` 的 Service 会以某个 OneUptime 设置的名称给它一个诸如 `REDIS_PORT=tcp://10.96.12.7:6379` 的值：探测器会忽略它，并在日志中说明。当 `/status/live` 停止响应时，Kubernetes 会重启探测器；当 `/status/ready` 表示它已连接到 OneUptime 时，才认为它已就绪。

这种方式可以运行除合成监视器以外的所有类型的监视器。合成监视器需要探测器旁边有一个 `browser-runner`，安装脚本也会启动它：请参阅[运行合成监视器](#运行合成监视器)。

### 检查它是否连接

一两分钟内， **自定义探测器** 表中探测器的 **状态** 会变为 **已连接** 。如果仍是 **已断开** ，原因写在探测器的日志里：参见 [诊断已断开的探测器](#诊断已断开的探测器)。

### 让探测器检查监视器

探测器只检查添加了它的监视器。新监视器在 **创建监视器** 的 **探测器与间隔** 步骤中选择探测器。对于已有的监视器，打开它并前往 **配置 → 探测器与间隔** 。该页面有三张卡片：

- **监控间隔** ：监视器的每个探测器检查它的频率。选择一个间隔后会立即保存。合成、Custom Code 和 SSL 证书监视器提供 5 分钟或更长的间隔；已经使用更短间隔或通过 API 设置了计划的监视器会保留原设置，并在列表中显示。
- **探测器** ：点击 **添加探测器** ，选择你的自定义探测器。要让某个探测器不再检查此监视器，可在该行菜单中用 **编辑** 关闭它，或删除该行。
- **探测器一致性** ：监视器状态改变前，需要有多少个探测器看到相同的结果，填入句子"一致的探测器达到 ... 时更改此监视器的状态"中。留空表示全部。只有已启用且已连接的探测器参与，因此比它们更大的数字也表示全部。如果某个探测器已有 15 分钟或更久无法检查此监视器（例如没有浏览器的探测器遇到合成监视器），它在再次检查此监视器之前不参与。离开输入框或按 **Enter** 时保存该数字。

探测器不检查的监视器（手动、入站请求、入站邮件、服务器、网络设备和遥测监视器）没有探测器与间隔页面。
:::

> [!TIP]
> 需要检查私有地址（如 `http://10.0.0.5/health`）的探测器需要 `PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=true`。在你允许之前，探测器会拒绝私有地址：参见 [私有网络访问](/docs/self-hosted/private-network-access)。 如果不需要在宿主机端口被动接收 Syslog 或流数据，请设置 `PROBE_SYSLOG_RECEIVER_ENABLED=false` 和 `PROBE_NETFLOW_RECEIVER_ENABLED=false`（或使用服务器提供的 `/install/probe` 脚本，它默认关闭这两个监听器）。

## 运行合成监视器

探测器自身没有浏览器。[合成监视器](/docs/monitor/synthetic-monitor)在它旁边的第二个容器 `browser-runner`（`oneuptime/browser-runner`）中运行，其中包含 Chromium 和 Firefox。没有它时，探测器会检查所有其他类型的监视器，但没有其他探测器检查的合成监视器则完全不会被检查：它的页面会说明这一点，并通知其所有者一次。安装脚本会在探测器旁边启动一个 `browser-runner`。使用其他方式时，请这样设置探测器：

:::tabs
@tab Docker
启动 `browser-runner`：

```bash
docker run --name oneuptime-browser-runner --network host --restart unless-stopped \
  --user 65532:65532 \
  -v oneuptime-browser-runner-key:/run/oneuptime-browser-runner \
  -d oneuptime/browser-runner:{{PROBE_IMAGE_TAG}}
```

然后用 `docker rm -f oneuptime-probe` 删除探测器，再加上三行重新运行它：

```bash
docker run --name oneuptime-probe --network host --restart unless-stopped \
  -v oneuptime-browser-runner-key:/run/oneuptime-browser-runner:ro \
  -e PROBE_BROWSER_RUNNER_URL=http://127.0.0.1:4100 \
  -e PROBE_BROWSER_RUNNER_KEY_FILE=/run/oneuptime-browser-runner/key \
  -e PROBE_KEY=<probe-key> \
  -e PROBE_ID=<probe-id> \
  -e ONEUPTIME_URL=https://oneuptime.com \
  -e PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=false \
  -d oneuptime/probe:{{PROBE_IMAGE_TAG}}
```
@tab Docker Compose
```yaml title="docker-compose.yml"
services:
  oneuptime-probe:
    image: oneuptime/probe:{{PROBE_IMAGE_TAG}}
    container_name: oneuptime-probe
    environment:
      - PROBE_KEY=<probe-key>
      - PROBE_ID=<probe-id>
      - ONEUPTIME_URL=https://oneuptime.com
      - PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=false
      - PROBE_BROWSER_RUNNER_URL=http://127.0.0.1:4100
      - PROBE_BROWSER_RUNNER_KEY_FILE=/run/oneuptime-browser-runner/key
    volumes:
      - browser-runner-key:/run/oneuptime-browser-runner:ro
    network_mode: host
    restart: unless-stopped

  browser-runner:
    image: oneuptime/browser-runner:{{PROBE_IMAGE_TAG}}
    user: "65532:65532"
    volumes:
      - browser-runner-key:/run/oneuptime-browser-runner
    network_mode: host
    restart: unless-stopped

volumes:
  browser-runner-key:
```

然后用 `docker compose up -d` 启动两者。
@tab Kubernetes
在 `oneuptime-probe.yaml` 中把 `browser-runner` 加入探测器的 Pod，并把以下几行加入探测器自身的容器：

```yaml title="oneuptime-probe.yaml"
spec:
  template:
    spec:
      containers:
        - name: oneuptime-probe
          env:
            - name: PROBE_BROWSER_RUNNER_URL
              value: "http://127.0.0.1:4100"
            - name: PROBE_BROWSER_RUNNER_KEY_FILE
              value: "/run/oneuptime-browser-runner/key"
          volumeMounts:
            - name: browser-runner-key
              mountPath: /run/oneuptime-browser-runner
              readOnly: true
        - name: browser-runner
          image: oneuptime/browser-runner:{{PROBE_IMAGE_TAG}}
          securityContext:
            runAsUser: 65532
            runAsGroup: 65532
          resources:
            requests:
              memory: 256Mi
            limits:
              memory: 2Gi
          volumeMounts:
            - name: browser-runner-key
              mountPath: /run/oneuptime-browser-runner
      volumes:
        - name: browser-runner-key
          emptyDir:
            medium: Memory
```

然后用 `kubectl apply -f oneuptime-probe.yaml` 应用它。`browser-runner` 的内存限制为 2Gi，一次运行一个合成检查：[合成监控](/docs/monitor/synthetic-monitor#限制) 说明了同时运行更多检查需要什么。
@tab install.sh
安装脚本会同时启动两者。对于在 OneUptime 18.8 之前安装的探测器，请用相同的 ID 和密钥再次运行 `install.sh`：它会添加 `browser-runner`，并保留探测器 `.env` 中的设置。
:::

`browser-runner` 只监听 `127.0.0.1`，并且只接受带有密钥的检查。它每次启动时都会把该密钥写入共享文件夹，因此只有探测器能使用它。它以探测器的用户 `65532` 运行，以便探测器能读取密钥。

如果端口 4100 被其他程序占用（例如在运行 OneUptime 本身的服务器上），请把 `browser-runner` 的 `PORT` 设为空闲端口，并在 `PROBE_BROWSER_RUNNER_URL` 中使用同一端口。安装脚本接受 `PROBE_BROWSER_RUNNER_PORT`。如果探测器[通过代理](#通过代理连接)连接，请给 `browser-runner` 相同的 `HTTP_PROXY_URL`、`HTTPS_PROXY_URL` 和 `NO_PROXY`：它的浏览器也通过代理访问。

:::details 在 Docker Compose 上运行第二个全局探测器
Docker Compose 会为 `probe-1` 启动一个 `browser-runner`。如果你还运行 `docker-compose.base.yml` 中的 `probe-2`，请在 `docker-compose.override.yml` 中为它单独配置一个，然后运行 `npm start`：

```yaml title="docker-compose.override.yml"
services:
  probe-2:
    image: oneuptime/probe:${APP_TAG}
    extends:
      file: ./docker-compose.base.yml
      service: probe-2
    environment:
      PROBE_BROWSER_RUNNER_URL: http://127.0.0.1:4101
      PROBE_BROWSER_RUNNER_KEY_FILE: /run/oneuptime-browser-runner/key
    volumes:
      - browser-runner-2-key:/run/oneuptime-browser-runner

  browser-runner-2:
    image: oneuptime/browser-runner:${APP_TAG}
    extends:
      file: ./docker-compose.base.yml
      service: browser-runner
    environment:
      PORT: 4101
    volumes:
      - browser-runner-2-key:/run/oneuptime-browser-runner

volumes:
  browser-runner-2-key:
```
:::

## 探测器执行 Ping 需要什么

探测器的镜像以用户 `65532` 运行，而不是 root。Docker 以及使用大多数容器运行时的 Kubernetes 会授予容器 `NET_RAW` 能力，镜像再把它交给 `ping`、网络发现和抓包。用上面任一命令启动的探测器不需要更多设置。

无法执行 Ping 的探测器会在其页面的**自检**下说明这一点及其原因。它需要以下其中一项：

- **`NET_RAW` 能力。** 在 Docker 中用 `--cap-add NET_RAW` 添加，在 Docker Compose 中用 `cap_add`，在 Kubernetes 中用 `securityContext.capabilities.add`。如果 Docker 版本低于 26，请去掉 `no-new-privileges`：它会让 root 以外的任何用户都得不到该能力。
- **包含其用户的 `net.ipv4.ping_group_range`。** 使用主机网络时，以主机的值为准：`sudo sysctl -w net.ipv4.ping_group_range="0 2147483647"`。在 Kubernetes 中，请在探测器 Pod 的 `securityContext.sysctls` 下设置。这足以用于 Ping 和 IP 监视器以及发现，但不足以用于抓包。

使用 1024 以下端口的接收器（例如用于 SNMP 陷阱的 UDP 162）同样需要 `NET_BIND_SERVICE` 能力，或者不高于该端口的 `net.ipv4.ip_unprivileged_port_start`。

## 更新探测器

探测器运行的是它启动时所用镜像的版本。要更新它，请使用相同的探测器 ID 和密钥，从 OneUptime 运行的版本的镜像 `oneuptime/probe:{{PROBE_IMAGE_TAG}}` 再次启动它。`oneuptime/probe:release` 镜像始终是最新版本，可能比自托管的 OneUptime 更新。

跟随稳定通道的服务器的探测器可以改为运行最新的稳定版本 `oneuptime/probe:stable`：请参阅[发布通道](/docs/installation/upgrading#发布通道)。

探测器旁边的 [`browser-runner`](#运行合成监视器) 来自同一个版本：请用同样的方式把 `oneuptime/browser-runner` 和探测器一起更新。`update.sh` 会同时更新两者。

:::tabs
@tab Docker
```bash
docker pull oneuptime/probe:{{PROBE_IMAGE_TAG}}
docker rm -f oneuptime-probe
```

然后再次运行[运行探测器](#运行探测器)中的命令。
@tab Docker Compose

把 `docker-compose.yml` 中探测器的 `image` 设为 `oneuptime/probe:{{PROBE_IMAGE_TAG}}`，然后：

```bash
docker compose pull oneuptime-probe
docker compose up -d oneuptime-probe
```
@tab Kubernetes
```bash
kubectl set image deployment/oneuptime-probe oneuptime-probe=oneuptime/probe:{{PROBE_IMAGE_TAG}}
```

在 `oneuptime-probe.yaml` 中写入同样的镜像，这样再次应用该文件时会保留它。
@tab install.sh
```bash
./oneuptime-probe/update.sh
```

`update.sh` 位于探测器的文件夹中，除非你设置了 `ONEUPTIME_PROBE_DIR`，否则就是 `./oneuptime-probe`。它会询问 OneUptime 运行的是哪个版本，从该版本的镜像启动探测器，并把版本写入探测器的 `.env`。无法访问 OneUptime 时，它不做任何更改并说明这一点。对于在安装脚本写入 `update.sh` 之前安装的探测器，请使用相同的 ID 和密钥再次运行 `install.sh`。

要让探测器在无人运行 `update.sh` 的情况下保持在 OneUptime 的版本上，请在运行 `install.sh` 时设置 `ONEUPTIME_PROBE_DAILY_UPDATE=true`：它会把 `update.sh` 加入运行它的用户的 crontab，每天运行一次。
:::

探测器的页面在 **探测器状态** 下显示它运行的版本。早于 17.1.0 的探测器无法生成[一次性验证码密钥](/docs/monitor/monitor-secrets#使用一次性验证码登录)的验证码：它的页面会说明这一点，它检查的监视器的表单也会。过旧而无法发送 JSON 数组、单个值或文本形式的 API 监视器请求正文，或无法请求端口监视器所要求的 [LDAP 应答](/docs/monitor/port-monitor#目录服务器)的探测器也是如此。

版本比 OneUptime 更新的探测器（例如在自托管 OneUptime 升级到某个版本之前，就已从 `oneuptime/probe:release` 启动的探测器）也会在其页面上说明这一点，并给出用于启动它的 OneUptime 版本的镜像。

当探测器落后 OneUptime 一个或更多主版本时，它的所有者会收到一次通知，说明它缺少什么，并附上本节的链接；没有所有者的探测器会通知项目所有者。只有当它落后于更新的主版本，或在更新后再次落后时，才会再次通知他们。每个人在 **用户设置 → 通知设置** 下的 **探测器落后一个主版本** 中选择接收方式：默认通过电子邮件。只落后几个次版本的探测器会在其页面上显示，不会通知任何人。

## 探测器上报时发送的内容

探测器发送的每个请求都带有它的 ID 和密钥、它运行的版本以及它能做什么；它每分钟上报一次，附上它所知道的自身地址，以及自上次上报以来它出现的问题。除了检查结果以及其警告和错误的内容之外，不会发送关于你网络的其他任何信息。

每个请求还会在 `User-Agent` 标头中写明探测器及其版本，例如 `OneUptime-Probe/19.0.0`。自托管 OneUptime 前面的防火墙可以凭这个名称让探测器通过：请参阅[让探测器、代理和 CLI 通过防火墙](/docs/installation/docker-compose#让探测器代理和-cli-通过防火墙)。

| 字段 | 发送时机 | OneUptime 如何使用 |
| --- | --- | --- |
| `probeVersion` | 每个请求 | 保存探测器运行的版本。它的页面和 **自定义探测器** 会在它比 OneUptime 旧时显示出来，并在它落后一个主版本时通知其所有者一次。 |
| `probeCapabilities` | 每个请求 | 只把探测器能做的工作交给它。需要更新的探测器才能运行的检查会失败，并附一句提示更新探测器。 |
| `probeInterfaceAddresses` | 每分钟一次 | 保存探测器网络接口上的地址，以及 `PROBE_HOST_IP_ADDRESSES` 提供给它的地址。[安全事件](/docs/telemetry/security-events) 据此在您的网络流中识别探测器自身的轮询、发现和监控检查，封禁列表也从不封禁这些地址。环回、链路本地和组播地址不会保留。 |
| `recentProblems` | 随上报发送，有新内容时 | 只在 Valkey 中保存 24 小时：探测器记录的警告和错误（最多最近 50 条）、它每次无法访问 OneUptime 的情况，以及它在启动时打印的设置（发送一次，之后每小时一次）。密钥和密码会像在其日志中一样被隐藏。它的页面会在 **最近的问题** 和 **启动设置** 下向项目所有者和项目管理员显示这些内容。探测器以 `PROBE_SEND_RECENT_LOGS=false` 启动时不发送。 |

OneUptime 还会保存探测器上报时所用的地址，即 OneUptime 看到的地址：如果您的网络有 NAT，就是 NAT 的地址。探测器的页面会在 **探测器状态** 下，以 **上报地址** 和 **接口地址** 向能读取该探测器的人显示这两项，尚未上报过的探测器则两项都不显示。

探测器对自身地址的说法只是它的一面之词，任何持有其密钥的人都可以声称任何地址。因此安全事件从不仅凭地址就把流量搁置：它到达的每个主机和端口也必须是探测器被设置要到达的，超出部分都会被报告，并注明该探测器。

## 通过代理连接

如果探测器必须经过代理才能访问 OneUptime 或它检查的站点，请把代理的地址告诉它：

| 变量 | 作用 |
| --- | --- |
| `HTTPS_PROXY_URL` | HTTPS 地址使用的代理，包括 OneUptime 本身和大多数站点。 |
| `HTTP_PROXY_URL` | 普通 HTTP 地址使用的代理。 |
| `NO_PROXY` | 探测器直接访问的主机，用逗号分隔。 |

代理地址写作 `http://proxy.example.com:8080`；如果代理需要用户名和密码，写作 `http://username:password@proxy.example.com:8080`。大多数代理两种地址都能处理，所以请把两个变量设为同一个 URL。

:::tabs
@tab Docker
```bash
docker run --name oneuptime-probe --network host --restart unless-stopped \
  -e PROBE_KEY=<probe-key> \
  -e PROBE_ID=<probe-id> \
  -e ONEUPTIME_URL=https://oneuptime.com \
  -e PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=false \
  -e HTTP_PROXY_URL=http://proxy.example.com:8080 \
  -e HTTPS_PROXY_URL=http://proxy.example.com:8080 \
  -e NO_PROXY=localhost,.internal.example.com \
  -d oneuptime/probe:{{PROBE_IMAGE_TAG}}
```
@tab Docker Compose
```yaml title="docker-compose.yml"
services:
  oneuptime-probe:
    image: oneuptime/probe:{{PROBE_IMAGE_TAG}}
    container_name: oneuptime-probe
    environment:
      - PROBE_KEY=<probe-key>
      - PROBE_ID=<probe-id>
      - ONEUPTIME_URL=https://oneuptime.com
      - PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=false
      - HTTP_PROXY_URL=http://proxy.example.com:8080
      - HTTPS_PROXY_URL=http://proxy.example.com:8080
      - NO_PROXY=localhost,.internal.example.com
    network_mode: host
    restart: unless-stopped
```
@tab Kubernetes
```yaml title="oneuptime-probe.yaml"
apiVersion: apps/v1
kind: Deployment
metadata:
  name: oneuptime-probe
spec:
  selector:
    matchLabels:
      app: oneuptime-probe
  template:
    metadata:
      labels:
        app: oneuptime-probe
    spec:
      enableServiceLinks: false
      containers:
        - name: oneuptime-probe
          image: oneuptime/probe:{{PROBE_IMAGE_TAG}}
          env:
            - name: PROBE_KEY
              valueFrom:
                secretKeyRef:
                  name: oneuptime-probe
                  key: PROBE_KEY
            - name: PROBE_ID
              value: "<probe-id>"
            - name: ONEUPTIME_URL
              value: "https://oneuptime.com"
            - name: HTTP_PROXY_URL
              value: "http://proxy.example.com:8080"
            - name: HTTPS_PROXY_URL
              value: "http://proxy.example.com:8080"
            - name: NO_PROXY
              value: "localhost,.internal.example.com"
            - name: PROBE_HOST_IP_ADDRESSES
              valueFrom:
                fieldRef:
                  fieldPath: status.hostIPs
          resources:
            requests:
              memory: 512Mi
            limits:
              memory: 2Gi
          livenessProbe:
            httpGet:
              path: /status/live
              port: 3874
            initialDelaySeconds: 30
            periodSeconds: 15
          readinessProbe:
            httpGet:
              path: /status/ready
              port: 3874
            periodSeconds: 10
```
:::

经过代理的内容：

- **探测器自身发往 OneUptime 的请求。**
- **监视器的 HTTP 检查** ：Website、API、外部状态页、SSL 证书、合成和域名监视器。SSL 证书和合成监视器使用 `HTTPS_PROXY_URL`，只设置了 `HTTP_PROXY_URL` 时则使用它。Custom Code 监视器的请求直接发出，不经过代理。
- **不包括其他检查。** Ping、Port、DNS、SNMP 等非 HTTP 的检查直接连接。

`NO_PROXY` 条目可以是主机名（`api.internal`）、以点或 `*.` 开头表示其下所有名称的域名（`.internal.example.com`）、这两者之一加上 `:port`、一个地址（`10.0.0.5`、`fd00::5`）、一个地址范围（`10.0.0.0/8`、`fd00::/8`），或者表示所有内容的 `*`。地址范围匹配的是 URL 中包含该范围内地址的监视器，而不是解析到该范围内的主机名：这样的名称也要列出。每个监视器都以同样的方式读取该列表，探测器会在启动时为每个它无法读取的条目记录一条警告，并忽略该条目。小写的 `http_proxy`、`https_proxy` 和 `no_proxy`，以及 `HTTP_PROXY` 和 `HTTPS_PROXY` 也都可以使用。

## 监控 IPv6 目标

只有探测器自身的网络有 IPv6 时，它才能监控 IPv6 目标：

- **带 `--network host` 的 Docker，或带 `network_mode: host` 的 Compose** （上面的配置）：探测器共享主机的网络，因此只有主机有 IPv6 时它才有。
- **Docker 桥接网络** （不使用主机网络时得到的网络）：没有 IPv6，除非为该网络开启了 IPv6（见下文）。
- **Kubernetes** ：只有在双栈或纯 IPv6 集群上，Pod 才有 IPv6。

要检查，可在探测器内部 ping 一个公网 IPv6 地址：

:::tabs
@tab Docker
```bash
docker exec oneuptime-probe ping -6 -c 1 2001:4860:4860::8888
```
@tab Kubernetes
```bash
kubectl exec deploy/oneuptime-probe -- ping -6 -c 1 2001:4860:4860::8888
```
:::

`1 received` 表示探测器可以访问 IPv6 目标。如果探测器没有可用的 IPv6，`ping` 会立即失败，错误会说明原因：

| 错误 | 含义 |
| --- | --- |
| `Network is unreachable` | 探测器的网络没有 IPv6 路由：没有 IPv6 的 Docker 桥接网络、仅 IPv4 的 Kubernetes 集群，或没有 IPv6 连接的主机。 |
| `Cannot assign requested address` | 探测器的网络命名空间中关闭了 IPv6。检查 `net.ipv6.conf.all.disable_ipv6` 和 `net.ipv6.conf.lo.disable_ipv6`：在[与探测器共享网络的容器](#从探测器内部测试)中运行 `cat /proc/sys/net/ipv6/conf/all/disable_ipv6`，关闭时会输出 `1`。使用主机网络时，这些是主机的设置。 |
| `Address family not supported by protocol` | 内核以 `ipv6.disable=1` 启动，因此这台机器完全没有 IPv6。从内核命令行中删除它并重启，或在另一台机器上运行探测器。 |

在每种情况下都没有向目标发送任何内容，因此探测器无法判断它是否正常。检查仍会失败，但 Ping 监视器的失败原因会指出是探测器的问题，而不是说目标没有响应：

```text
This probe cannot send IPv6 traffic (ping6: connect: Cannot assign requested address), so 2001:db8::1 was never contacted. The probe has no usable IPv6 address or route; this says nothing about whether 2001:db8::1 is up. Monitor IPv6 destinations from a probe that has IPv6 connectivity.
```

随失败一起记录的网络路径显示 `Traceroute could not run: this probe cannot send IPv6 traffic (...)`。修好探测器的网络，或把监视器移到有 IPv6 的探测器上。

### 不使用主机网络时的 IPv6

如果无法使用主机网络，请把探测器接入一个开启了 IPv6 的 Docker 网络。主机本身仍然需要 IPv6。

```bash
docker network create --ipv6 oneuptime-probe-ipv6
docker run --name oneuptime-probe --network oneuptime-probe-ipv6 --restart unless-stopped -e PROBE_KEY=<probe-key> -e PROBE_ID=<probe-id> -e ONEUPTIME_URL=https://oneuptime.com -d oneuptime/probe:{{PROBE_IMAGE_TAG}}
```

Docker Engine 27 及更高版本会为该网络选择一个 IPv6 子网，并把探测器的出站 IPv6 伪装在主机地址之后。更早的版本需要显式的 IPv6 子网（例如 `docker network create --ipv6 --subnet fd00:0:0:1::/64 oneuptime-probe-ipv6`），以及 `/etc/docker/daemon.json` 中的 `"ip6tables": true` 和 `"experimental": true`。使用 Docker Compose 时，删除 `network_mode: host`，并在探测器的网络上设置 `enable_ipv6: true`。

## 发现扫描中的 NetBIOS 名称查询

开启了 **查询 Windows 名称（NetBIOS）** 的 [网络发现扫描](/docs/monitor/network-device-monitor) 会从探测器向每台没有 SNMP 系统名称的主机发送 NetBIOS 名称查询（NBSTAT）。对使用它的扫描，请允许以下流量：

- **查询哪些主机：** 所有没有 SNMP 系统名称的已发现主机，并且只查询私有地址（`10.0.0.0/8`、`172.16.0.0/12`、`192.168.0.0/16`）或运营商级 NAT 地址（`100.64.0.0/10`）。从不查询公网地址。先查询同样没有反向 DNS 名称（PTR）的主机，再查询有反向 DNS 名称的主机。
- **出站：** 从探测器上一个临时（随机、高编号）源端口发往这些主机 UDP 端口 137 的 UDP。上面的代理设置不适用于它。
- **入站：** 从每台主机的 UDP 端口 137 回到该临时端口的应答。有状态防火墙会自动放行。没有应答时，这些主机仍以 IP 地址命名。

该查询不需要额外的容器 capability，在 Kubernetes Pod 网络中也能工作。每次扫描最多查询 2,000 台主机（`PROBE_DISCOVERY_NETBIOS_MAX_HOSTS` 可提高到 4,000），对未应答的主机再发送一次查询，按每秒约 100 个的速度发送查询，并在按这项工作量确定的时间限制处停止 - 完整查询 2,000 台主机约需 54 秒，任何情况下都不超过两分钟。无论扫描如何设置，全局探测器都不会发送 NetBIOS 查询，所以需要 NetBIOS 名称的扫描请从自定义探测器运行。新扫描默认开启此选项。向大量主机发送 NBSTAT 查询可能触发入侵检测规则，因此在意这一点的网络上请关闭它，或事先告知你的安全团队。

## 环境变量

探测器在启动时从环境中读取设置：修改后请重启探测器。探测器无法读取的数字，或超出变量允许范围的数字，会被忽略并使用默认值；数据包捕获的上限则会被调整到其范围之内。

### 必填

| 变量 | 说明 |
| --- | --- |
| `PROBE_KEY` | 探测器的密钥，来自 **显示 ID 和密钥** 。没有它，探测器在启动时就会停止。 |
| `PROBE_ID` | 探测器的 ID，来自 **显示 ID 和密钥** 。没有它，探测器在启动时就会停止。 |
| `ONEUPTIME_URL` | OneUptime 的位置：`https://oneuptime.com`，或你自己安装的地址。没有它，探测器在启动时就会停止。 |

### 检查监视器

| 变量 | 默认值 | 作用 |
| --- | --- | --- |
| `PROBE_MONITORING_WORKERS` | `10` | 探测器同时检查的监视器批次数。 |
| `PROBE_MONITOR_FETCH_LIMIT` | `50` | 一个批次中的监视器数量。 |
| `PROBE_MONITOR_RETRY_LIMIT` | `3` | 监视器检查首次失败后的重试次数，在步骤没有设置自己的重试次数时使用，因此最多尝试 4 次。`0` 关闭重试。 |
| `PROBE_MONITOR_CHECK_TIMEOUT_IN_MS` | `900000` | 检查一个监视器的期限。到期仍未完成的检查即为失败，监视器会在下一个周期再次检查。提高合成脚本超时时，默认值也会随之增大，因此脚本永远不会被中途截断。 |
| `PROBE_SYNTHETIC_MONITOR_SCRIPT_TIMEOUT_IN_MS` | `60000` | 合成监视器脚本的超时时间，单位为毫秒。 |
| `PROBE_BROWSER_RUNNER_URL` | 无 | 探测器的 `browser-runner` 应答的地址，例如 `http://127.0.0.1:4100`。没有它，探测器不会运行合成监视器。请参阅[运行合成监视器](#运行合成监视器)。 |
| `PROBE_BROWSER_RUNNER_KEY_FILE` | 无 | `browser-runner` 写入其密钥的文件。探测器在每次检查时都会发送该密钥。 |
| `PROBE_BROWSER_RUNNER_KEY` | 无 | 密钥本身，用于没有共享文件夹的探测器和 `browser-runner`：请在两者上设置相同的密钥。 |
| `PROBE_SYNTHETIC_MONITOR_CHROMIUM_SANDBOX_ENABLED` | `false` | 这是 `browser-runner` 的设置：在那里设为 `true` 后，合成监视器中的 Chromium 会在它自己的沙箱中运行。只有在它的容器使用允许沙箱的 seccomp 配置文件（例如 Playwright 的配置文件）运行时才开启它：没有这样的配置文件，Chromium 无法启动。关闭时，`browser-runner` 会在启动时记录一条警告。 |
| `PROBE_SYNTHETIC_MONITOR_MAX_QUEUE_SIZE` | `16` | 此探测器停止继续领取任务之前，等待浏览器槽位的合成监视器运行数量上限，最小值为 1。默认为探测器合成并发数的 4 倍（至少为 4）。 |
| `PROBE_CUSTOM_CODE_MONITOR_SCRIPT_TIMEOUT_IN_MS` | `60000` | Custom Code 监视器脚本的超时时间，单位为毫秒。 |
| `PROBE_ALLOW_PRIVATE_NETWORK_MONITORS` | `false` | 设为 `true` 后，此探测器上的 Website、API、外部状态页 和 Custom Code 监视器可以访问私有地址。参见 [私有网络访问](/docs/self-hosted/private-network-access)。 |
| `PROBE_CERTIFICATE_REVOCATION_CHECK_ENABLED` | `true` | 此探测器上的 SSL 证书、Website 和 API 监视器会像浏览器一样，询问证书的颁发机构是否已吊销该证书。设为 `false` 可停止询问，例如在无法访问互联网的探测器上。探测器无法连接的颁发机构永远不会被当作吊销：对于每个无法连接的响应程序，探测器大约每 5 分钟会等待几秒。参见 [SSL 证书监控](/docs/monitor/ssl-certificate-monitor)。 |
| `PROBE_CRL_CACHE_MAX_MB` | `64` | 此探测器保存证书吊销列表（CRL）所用的内存，单位为 MB，最小值为 1。每个 CRL 会保存到其颁发机构的下一次更新，最长 1 小时，之后只有在它有变化时才会重新下载。如果你的监视器使用的 CRL 放不下，探测器会提前重新下载其中一些，并且每小时最多记录一次警告日志。 |
| `PROBE_NETWORK_DEVICE_POLL_CONCURRENCY` | `25` | 探测器同时轮询的网络设备数量。轮询设备很多的探测器可以调高它。 |
| `PROBE_MAX_CONCURRENT_TRACEROUTES` | `8` | 探测器在网络监视器检查失败后同时运行路由追踪的最大数量，范围为 1 到 64。 |
| `PROBE_HOLD_RESULTS_WHEN_OFFLINE` | `true` | 设为 `false` 时，探测器失去其原有的互联网访问期间，会报告对公网地址的每一次失败检查，而不是在探测器恢复之前保留其结果。请参阅[探测器失去互联网访问时](#探测器失去互联网访问时)。 |
| `PROBE_INTERNET_ACCESS_CHECK_ENABLED` | `true` | 在无法访问互联网的网络中设为 `false`：探测器不再向互联网上的任何站点询问自己是否在线，并按原样报告每一次失败的检查。请参阅[探测器失去互联网访问时](#探测器失去互联网访问时)。 |

合成监视器运行时的限制（同时运行的数量、内存和磁盘）见 [合成监控](/docs/monitor/synthetic-monitor) 页面。

### 与 OneUptime 通信

| 变量 | 默认值 | 作用 |
| --- | --- | --- |
| `HTTP_PROXY_URL`、`HTTPS_PROXY_URL`、`NO_PROXY` | 无 | 代理设置：参见 [通过代理连接](#通过代理连接)。 |
| `PROBE_API_REQUEST_TIMEOUT_IN_MS` | `45000` | 探测器发往 OneUptime 的每个请求的期限。 |
| `PROBE_API_SLOW_REQUEST_THRESHOLD_IN_MS` | `10000` | 发往 OneUptime 的请求慢于此值时记录警告。 |
| `PROBE_HOST_IP_ADDRESSES` | 无 | 不使用主机网络的探测器的主机 IP 地址，以逗号分隔：每次上报时与探测器自身的地址一起列出。参见 [运行探测器](#运行探测器)。 |
| `PROBE_INGEST_BATCH_SIZE` | `50` | 探测器在单次批量请求中发送给 OneUptime 的最大检查结果数，范围 1 到 200。 |
| `PROBE_INGEST_FLUSH_INTERVAL_MS` | `300` | 探测器发送未满批次检查结果前的最长等待时间（毫秒），范围 0 到 10000。 |
| `PROBE_INGEST_MAX_QUEUE_SIZE` | `2000` | OneUptime 繁忙或无法连接时探测器在内存中缓存的最大未发送检查结果数，范围 1 到 50000。这些结果合计最多占用 256 MB。 |
| `PROBE_NETWORK_DEVICE_INGEST_BATCH_SIZE` | `25` | 探测器在单次批量请求中发送给 OneUptime 的最大网络设备轮询结果数，范围 1 到 100。 |
| `PROBE_NETWORK_DEVICE_INGEST_FLUSH_INTERVAL_MS` | `500` | 探测器发送未满批次网络设备轮询结果前的最长等待时间（毫秒），范围 0 到 10000。 |
| `PROBE_NETWORK_DEVICE_INGEST_MAX_QUEUE_SIZE` | `1000` | OneUptime 繁忙时探测器在内存中缓存的最大未发送网络设备轮询结果数，范围 1 到 20000。这些结果合计最多占用 256 MB。 |
| `PROBE_SEND_RECENT_LOGS` | `true` | 设为 `false` 时，上报时不发送探测器记录的任何警告和错误、它无法访问 OneUptime 的时间以及它的启动设置：它们只保留在它自己的日志中。请参阅[探测器上报时发送的内容](#探测器上报时发送的内容)。 |

对于自托管 OneUptime 运行的探测器，`PROBE_SEND_RECENT_LOGS` 在 Docker Compose 中是 `config.env` 里的 `GLOBAL_PROBE_1_SEND_RECENT_LOGS`（名称由 `GLOBAL_PROBE_2_NAME` 设定的探测器则是 `GLOBAL_PROBE_2_SEND_RECENT_LOGS`），在 Helm chart 中是值里的 `probes.<name>.sendRecentLogs`。

### 网络发现

| 变量 | 默认值 | 作用 |
| --- | --- | --- |
| `PROBE_DISCOVERY_SCAN_TIMEOUT_IN_MS` | `5400000`（90 分钟） | 一轮网络发现扫描的期限，超过后放弃，并将扫描报告为失败。 |
| `PROBE_DISCOVERY_PROGRESS_INTERVAL_IN_MS` | `30000` | 正在进行的发现扫描上传已发现主机的频率，这样长时间的扫描也能显示进度，其设备可在扫描完成前导入。最小值 `5000`。 |
| `PROBE_DISCOVERY_SCAN_CONCURRENCY` | `0` | 一轮发现扫描同时探测的地址数量（固定值）。不设置（或设为 `0`）时，根据扫描目标自动确定；除非探测器容器特别小或特别大，这正是你需要的。 |
| `PROBE_DISCOVERY_REVERSE_DNS_BUDGET_IN_MS` | `0` | 为扫描发现的主机查询反向 DNS 名称（PTR）的时间限制，单位为毫秒。见下文。 |
| `PROBE_DISCOVERY_NETBIOS_MAX_HOSTS` | `0` | 一次扫描的 NetBIOS 查询最多可询问的主机数。见下文。 |
| `PROBE_DISCOVERY_MAX_CONCURRENT_SCANS` | `4` | 此探测器上同时运行的独立发现扫描的最大数量，范围 1 到 16。见下文。 |

`PROBE_DISCOVERY_REVERSE_DNS_BUDGET_IN_MS`：不设置（或设为 `0`）时，根据主机数量确定限制：约 860 台主机以内为 60 秒，随主机数增加，最多 10 分钟。可设为 1000 到 1200000。查询未能按时覆盖的主机不会获得反向 DNS 名称（除非 SNMP 或 NetBIOS 为其命名，否则按 IP 地址列出），扫描的状态消息会说明遗漏了多少。超时或失败的查询会在限制内重试一次，并依次询问探测器的每个名称服务器。对位于慢速 DNS 服务器后的大型网络，请调高此值。

`PROBE_DISCOVERY_NETBIOS_MAX_HOSTS`：对于开启了 NetBIOS 名称的扫描，查询会询问每台没有 SNMP 系统名称的主机，没有反向 DNS 名称的主机优先。不设置（或设为 `0`）时保持内置上限 2,000；可设为 1 到 4000。超出上限的主机不会被询问，扫描的状态消息会说明数量。调高它也会延长查询时间（时间限制据此确定：4,000 台主机约 104 秒），并在网络上发送更多 NBSTAT 数据报，而入侵检测规则会关注这些数据报。

`PROBE_DISCOVERY_MAX_CONCURRENT_SCANS`：只要还有容量，探测器每分钟检查一次是否有其他待处理的扫描，因此一个长时间的扫描不会阻塞所有其他扫描。所有槽位都被占用时，其他扫描保持待处理，直到有槽位空出。每个扫描都有自己的主机并发数，因此资源用量随这两个设置增长；对于小型容器，请降低其中任一限制。设为 1 时扫描按顺序依次运行。

在把自定义探测器升级为使用并发发现之前，请先升级 OneUptime 服务器。服务器必须能排除探测器仍在运行的扫描，这样编辑正在运行的扫描时，其新配置才能安全地排队。将升级后的探测器连接到旧服务器时，请在服务器升级之前设置 `PROBE_DISCOVERY_MAX_CONCURRENT_SCANS=1`。

### 数据包捕获

| 变量 | 默认值 | 作用 |
| --- | --- | --- |
| `PROBE_PACKET_CAPTURE_ENABLED` | 关闭 | 设为 `true` 后，拥有权限的人可以从控制台在此探测器上启动数据包捕获。捕获还需要主机网络和 `NET_RAW` capability。参见 [抓包](/docs/probe/packet-capture)。 |
| `PROBE_PACKET_CAPTURE_MAX_DURATION_IN_SECONDS` | `1800` | 此探测器运行的最长数据包捕获，范围 5 到 1800。 |
| `PROBE_PACKET_CAPTURE_MAX_FILE_SIZE_IN_MB` | `25` | 此探测器生成的最大捕获文件，范围 1 到 25。 |

### 探测器监听的内容

除非你开启某个监听器，或保留默认开启的监听器，否则探测器只建立出站连接：

| 监听器 | 设置 | 默认值 | 了解更多 |
| --- | --- | --- | --- |
| 入站请求和心跳 | `PROBE_INGRESS_PORT` | 关闭 | [入站请求 Ingress](/docs/probe/incoming-request-ingress) |
| SNMP Trap | `PROBE_SNMP_TRAP_RECEIVER_ENABLED` | 开启，UDP 162 | [网络设备监控](/docs/monitor/network-device-monitor) |
| Syslog | `PROBE_SYSLOG_RECEIVER_ENABLED` | 开启，UDP 和 TCP 5140 | [网络事件](/docs/monitor/network-events) |
| NetFlow、IPFIX 和 sFlow | `PROBE_NETFLOW_RECEIVER_ENABLED` | 开启，UDP 2055、4739 和 6343 | [网络流量](/docs/monitor/network-traffic) |
| 健康检查 | `PORT` | 开启，TCP 3874 | `/status/live` 和 `/status/ready` |

在容器中，只有使用主机网络或发布端口时，其他机器才能访问该端口。

Syslog 接收器每分钟最多转发 `PROBE_SYSLOG_RATE_LIMIT_PER_MINUTE` 条消息，默认 `600` 条。超过后，对于发送量不到其十分之一的设备，它仍会转发其消息，最多再转发同样多的数量；对于它读取为网络事件的消息也是如此，最多再转发同样多的数量。它会丢弃其余的消息，并记录丢弃了多少条，以及哪个地址发送得最多。

无法连接到 OneUptime 时（包括探测器先于 OneUptime 启动时），探测器会保留收到的 SNMP Trap、Syslog 消息和流记录，并在 OneUptime 响应后从最早的开始发送。最多保留 2,000 条 Trap、5,000 条消息和 15,000 条流记录，内容较大时会更少；超过后会丢弃最早的，并记录丢弃了多少条。它们只保存在探测器的内存中，因此重启探测器会丢失它们。

探测器也会保留其间各项检查发现的内容，并连同每次检查的时间一起发送。结果会等到其监视器该进行下一次检查时为止，最长一天；如果之后有更新的结果，就会略过旧的。最多有 `PROBE_INGEST_MAX_QUEUE_SIZE` 个结果等待，它们同样只保存在探测器的内存中。

`PROBE_NAME` 和 `PROBE_DESCRIPTION` 只由使用 `REGISTER_PROBE_KEY` 自行注册的探测器读取，例如自托管安装为所有项目运行的探测器。这类探测器每次启动时都会重新设置自己的名称和描述，因此要在这些变量中更改，而不是在 Admin Dashboard 中。自定义探测器的名称和描述取自控制台。

## 故障排除

### 诊断已断开的探测器

当探测器发往 OneUptime 的请求不再成功时，探测器会被标记为 `Disconnected`。探测器的日志会说明每个失败请求卡在哪里，因此很少需要猜测。

探测器再次连上 OneUptime 后，你无需在其主机上打开 shell，就能在它的页面上读到同样的信息。**最近的问题** 会说明它从何时到何时无法访问 OneUptime、有多少请求失败、它们卡在哪里，以及它的连通性自检结果如何，并列出它记录的警告和错误。**启动设置** 显示它在启动时打印的环境信息块。两者都会向项目所有者和项目管理员显示 24 小时；全局探测器的这些信息位于 Admin Dashboard 的 **OneUptime 健康状况 > 全局探测器** 下。探测器无法访问 OneUptime 时什么都发送不了，因此请读取它的日志。

:::steps
#### 阅读启动时打印的环境信息块

每个探测器在启动时都会把自己的设置打印成一行，以 `Settings of this probe` 开头，其中包含它使用的 OneUptime URL、请求截止时间、代理设置、它继承的 DNS 解析器、它的版本以及它运行的操作系统。它的页面会在 **启动设置** 下显示这些内容。每次报告问题时，请附上这些设置。

#### 找到失败报告

每个发往 OneUptime 的失败请求都会记录一行，其中包含 `stalledAt` 及其含义。`stalledAt` 是请求始终没能通过的阶段：

| `stalledAt` | 含义 |
| --- | --- |
| `SocketAssignment` | 没有任何内容离开这台机器。套接字池已满，或配置的代理始终没有建立 CONNECT 隧道。 |
| `TcpConnect` | 机器发送了 SYN，却没有收到任何回应：防火墙或安全设备在丢弃数据包，或主机不可达。 |
| `TlsHandshake` | TCP 已连接，TLS 始终没有完成。通常是检查 TLS 的中间设备所致。 |
| `RequestSend` | 已连接，但请求始终没有完整写出：对端停止了读取。 |
| `WaitingForServerResponse` | 请求已送达，服务器却没有返回任何内容。 **探测器的网络没有问题** ：请检查 OneUptime 服务器、它的负载均衡器和反向代理。 |
| `ResponseBody` | 服务器开始应答，却在中途停住了。 |
| `Unknown` | 探测器无法判断请求停在了哪里。接下来请阅读下面的连接自检。 |

#### 阅读连接自检

连续失败三次后，探测器会逐层测试同一台服务器（依次为 DNS、TCP、TLS，然后是一次真实的 HTTP 往返），并记录每个阶段及其耗时。第一个失败的阶段就是答案。配置了代理时，探测器测试的是到代理的那一段，因为那是它实际经过的唯一一段。该测试最多每五分钟运行一次。

#### 在请求失败之前留意慢请求

成功但耗时超过 `PROBE_API_SLOW_REQUEST_THRESHOLD_IN_MS` 的请求会连同耗时一起记录。开始记录 20 秒请求的探测器，正在逼近 45 秒的期限。
:::

在 OneUptime 服务器端，应答缓慢的探测器请求，或在发送应答前探测器已放弃的请求，也会连同探测器的 id 一起被记录。把这两份日志放在一起，就能看出问题出在连接的哪一端。

### 探测器滞后

当探测器的监视器在检查时间过后等待超过 1 分钟、因而检查频率低于设置时，探测器为 **滞后**。此时 **自定义探测器** 表格中探测器的 **状态** 会显示滞后多久，例如 15 分钟：即等待最久的监视器在检查时间过后已等待的时长。探测器页面的 **监视器检查** 也会显示这一点，以及从何时开始。对于自托管 OneUptime 自己运行的探测器，管理员仪表板中的 OneUptime 健康状况也会提示这一点，以及滞后多久、从何时开始。 它轮询的网络设备也是如此：当设备在轮询时间过后等待超过 1 分钟时，探测器的 **状态** 也会显示 **滞后**，探测器页面会显示 **网络设备轮询**，以及滞后多久、从何时开始。此时排队等候的设备会保持其监视器的状态，而不会变为离线，并且会通知探测器的所有者一次：参见[网络设备监控](/docs/monitor/network-device-monitor#一次一台设备)。全局探测器滞后时会通知主管理员，[探测器状态监控](/docs/monitor/probe-status-monitor) 可以在你自己的探测器滞后时发出警报。

探测器也可能因为 OneUptime 没有把工作分派给它而滞后：OneUptime 的 App 副本对大多数探测器的工作请求都回复繁忙，所有探测器会同时滞后。此时探测器页面会说明这一点以及从何时开始，而不是告诉你要在探测器上更改什么。探测器上无需做任何更改，一旦 OneUptime 重新分派工作，它就会赶上进度。在自托管 OneUptime 上，管理员仪表板中的 OneUptime 健康状况会列出这些 App 副本的名称，并说明该怎么做，首先是重启它们。主管理员会通过 [故障通知](/docs/emails/email-providers#在邮件或探测器停止时收到通知) 收到通知，这些副本也会各自在日志中写入一行 `Probe alarm:`。

探测器一次最多检查 `PROBE_MONITORING_WORKERS` × `PROBE_MONITOR_FETCH_LIMIT` 个监视器（默认 500 个），一有空位就会请求更多。它在每分钟的同一时刻请求监视器；当处理到期的监视器拖到下一分钟时，它此后会在每分钟中更早的时刻请求，因此它的监视器仍会每分钟检查一次。当到期的监视器多于它能检查的数量时，例如很多检查一直运行到超时，它就会滞后。要让它赶上来：

- 更新探测器。较旧的探测器每分钟只请求一次监视器，因此每分钟最多检查 `PROBE_MONITORING_WORKERS` × `PROBE_MONITOR_FETCH_LIMIT` 个监视器。
- 让它一次检查更多监视器：调高 `PROBE_MONITORING_WORKERS`，然后重启探测器。对于自托管 OneUptime 运行的探测器，在 Docker Compose 中是 `config.env` 里的 `GLOBAL_PROBE_1_MONITORING_WORKERS`（名称由 `GLOBAL_PROBE_2_NAME` 设定的探测器则是 `GLOBAL_PROBE_2_MONITORING_WORKERS`），在 Helm chart 中是值里该探测器的 `monitoringWorkers`。
- 给它更多 CPU 和内存，或用相同的 `PROBE_ID` 和 `PROBE_KEY` 再运行一个副本：副本会分担它的监视器。

探测器一次最多轮询 `PROBE_NETWORK_DEVICE_POLL_CONCURRENCY` 台网络设备（默认 25 台），一有空位就会请求更多。当到期的设备多于它能轮询的数量时，例如很多设备没有响应、轮询一直运行到超时，它就会滞后。要让它赶上来：

- 更新探测器。旧版探测器每分钟只请求一次设备，因此每分钟最多轮询 `NETWORK_DEVICE_POLL_FETCH_LIMIT` 台设备（默认 250 台）。
- 让它一次轮询更多设备：调高 `PROBE_NETWORK_DEVICE_POLL_CONCURRENCY`，然后重启探测器。对于自托管 OneUptime 运行的探测器，使用 Docker Compose 时是 `config.env` 中的 `GLOBAL_PROBE_1_NETWORK_DEVICE_POLL_CONCURRENCY`（名称由 `GLOBAL_PROBE_2_NAME` 设定的探测器则是 `GLOBAL_PROBE_2_NETWORK_DEVICE_POLL_CONCURRENCY`），使用 Helm chart 时是 values 中该探测器的 `networkDevicePollConcurrency`。
- 给它更多 CPU 和内存，或用相同的 `PROBE_ID` 和 `PROBE_KEY` 再运行一个副本：副本会分担它的设备。
- 把它的一部分设备移到另一个探测器。

在它的设备轮询滞后期间，它的页面会显示它每分钟轮询多少台设备、要按设置的频率轮询每台设备需要轮询多少台，以及要跟上进度应把 `PROBE_NETWORK_DEVICE_POLL_CONCURRENCY` 设为多少、运行多少个副本。它的所有者收到的通知也会说明同样的内容。对于自托管 OneUptime 自己运行的探测器，管理员仪表板中的 OneUptime 健康状况会说明应设置什么。

### 探测器失去互联网访问时

能访问互联网的探测器会在启动时以及每十分钟检查一次它是否仍能访问：它会通过其代理设置，以 HTTPS 访问 google.com、facebook.com、microsoft.com、youtube.com 和 apple.com。如果它曾访问到其中之一，而现在一个都访问不到，说明它失去了对外的通路（防火墙或代理变更、其主机上的 DNS 解析器故障、NAT 网关中断），对公网地址的每项检查都会因此失败。此时探测器会：

- 记录一行日志说明这一点，并随上报说明发生的时间和原因：Admin Dashboard 中的 OneUptime 健康状况会指出它，自定义探测器的页面会在 **互联网访问** 下说明这一点；
- 保留它对公网地址的失败检查结果，直到它再次能访问这些站点，就像 OneUptime Cloud 的探测器那样，这样它们的监视器会保持原有状态，而不会同时全部变为宕机。失败的检查会再次询问这些站点，因此从第一次失败开始就会保留结果。对私有地址（RFC 1918、CGNAT 和 IPv6 唯一本地地址、单标签名称、以 `.local` 或 `.internal` 结尾的名称，以及解析到这类地址的名称）的检查仍会被报告，每次测试监视器的运行也一样。如果合成监视器或自定义代码监视器的脚本中写出的地址都是公网地址，其失败的检查也会被保留。

设置 `PROBE_HOLD_RESULTS_WHEN_OFFLINE=false` 可以按原样报告每一次失败的检查。自启动以来从未访问到这些站点的探测器（例如位于隔离网络中的探测器）从不保留结果：它会像以往一样报告每一项检查。

在与互联网隔离的网络中，请设置 `PROBE_INTERNET_ACCESS_CHECK_ENABLED=false`，这样你的防火墙就不会看到访问这些站点的尝试。此时探测器不会访问其中任何一个站点：启动时不会，每十分钟不会，检查失败之后也不会。它也不会去尝试 Google、Microsoft 和 Apple 的邮件服务器，而无法发送 ping 的探测器原本会在互联网上的邮件服务器不响应 25 端口时这样做。它会按原样报告每一次失败的检查，自定义探测器的页面会在 **互联网访问** 下显示 **检查已关闭**。

对于自托管 OneUptime 运行的探测器，在 Docker Compose 中请在 `config.env` 里设置 `GLOBAL_PROBE_1_HOLD_RESULTS_WHEN_OFFLINE=false`（名称由 `GLOBAL_PROBE_2_NAME` 设定的探测器则是 `GLOBAL_PROBE_2_HOLD_RESULTS_WHEN_OFFLINE`）并运行 `npm start`，或者在 Helm chart 的值中设置 `probes.<name>.holdResultsWhenOffline: false` 并运行 `helm upgrade`。`GLOBAL_PROBE_1_INTERNET_ACCESS_CHECK_ENABLED=false` 和 `probes.<name>.internetAccessCheckEnabled: false` 以同样的方式关闭这项检查。

当有多个探测器检查相同的监视器时，OneUptime 还会指出在其他探测器通过的检查上失败的探测器：在最近 10 分钟内另一个探测器看到正常运行的至少 10 个监视器中，它的检查有超过 80% 失败。OneUptime 健康状况会说明这一点，自定义探测器的页面也会在 **其他探测器** 下说明。

### 从探测器内部测试

探测器能访问的地址和能找到的名称可能与你的计算机不同。在探测器的容器中运行以下命令，可以查看探测器看到的情况：

| 命令 | 显示的内容 |
| --- | --- |
| `ping -c 3 <address>` | 某个地址是否响应 ping。 |
| `traceroute <address>` | 到某个地址的路由。 |
| `oneuptime lookup <name>` | 某个名称的地址，与探测器的检查所找到的相同。 |
| `oneuptime lookup <address>` | 某个地址的名称，由探测器的每个 DNS 服务器分别给出。网络扫描用它来命名主机。 |
| `oneuptime in-container fetch <URL>` | 某个 URL 返回的 HTTP 状态，或者它没有响应的原因。 |
| `oneuptime in-container date` | 探测器的时钟。 |

:::tabs
@tab Docker
```bash
docker exec oneuptime-probe oneuptime lookup fileserver.example.com
```
@tab Kubernetes
```bash
kubectl exec deploy/oneuptime-probe -- oneuptime lookup fileserver.example.com
```
:::

19.1 之前的探测器有 `nslookup`，而没有 `oneuptime lookup`。

探测器的镜像中没有 shell，也没有其他工具。要使用自己的工具，请启动一个与探测器共享网络的容器：

:::tabs
@tab Docker
```bash
docker run --rm -it --network container:oneuptime-probe alpine sh
```
@tab Kubernetes
```bash
kubectl debug -it <probe-pod> --image=alpine -- sh
```
:::

### 其他问题

:::details 探测器启动后立即停止
它的日志会指出缺少什么：`PROBE_KEY is not set`、`Neither ONEUPTIME_URL nor PROBE_INGEST_URL is set` 或 `PROBE_ID is not set`。当这三项都已设置，但 ID 和密钥与任何探测器都不匹配时，OneUptime 会拒绝它们，探测器会立即停止，并在日志中记录 OneUptime 的回复：`No probe has this ID and key`。请用 **显示 ID 和密钥** 再次复制 ID 和密钥。

当 ID 属于某个探测器而密钥不是它的密钥时，探测器的页面也会在其连接状态下说明这一点：探测器最近一次被拒绝的时间以及来自哪个地址，保留 24 小时。
:::

:::details 探测器在无法访问 OneUptime 时启动
它会不断重试，一旦 OneUptime 响应就会连接：第一次失败后 30 秒重试，之后约每分钟一次。每次失败都会记录出了什么问题以及探测器何时重试，以 `Failed to register probe` 开头。连接之前，`/status/ready` 会回答它尚未注册。
:::

:::details 主机重启后探测器显示已断开
它启动时没有设置重启策略，因此保持停止状态。用 `docker start oneuptime-probe` 启动它，然后用 `docker update --restart unless-stopped oneuptime-probe` 为它设置该策略，这样下次重启后它会自行启动。
:::

:::details 探测器一直正常，直到有人重置了它的密钥
探测器页面上的 **重置探测器密钥** 会生成新密钥，旧密钥立即失效。用 **显示 ID 和密钥** 复制新密钥，把它设为 `PROBE_KEY`，然后重启探测器。

在此之前，探测器的页面会在其连接状态下说明这一点：探测器最近一次被拒绝的时间、来自哪个地址，以及它发送的密钥是重置之前的那个。
:::

:::details 自托管的全局探测器出现两次，旧的一直显示已断开
全局探测器只通过其密钥识别。用新密钥启动时，它会注册为一个同名的新全局探测器，而每个监视器仍留在旧的探测器上，旧探测器一直显示 **已断开**。重新生成密钥时就会发生这种情况，例如在 Argo CD 下使用 Helm chart，或使用 `helm template` 而没有设置 `gitops: argocd`。服务器的日志随后会指出新探测器并说明该怎么做。OneUptime 从不自行移动监视器：任何拥有 `REGISTER_PROBE_KEY` 的人都可以注册任意名称的探测器，因此名称说明不了任何问题。状态为 **已断开** 超过一天的全局探测器，不会再被分配给新监视器。

要让这些监视器重新得到检查，请在 Admin Dashboard 的 **设置 > 全局探测器** 下执行以下操作之一：

- 把旧密钥还给探测器。在旧行上选择 **显示 ID 和密钥**，把该密钥设为探测器的 `PROBE_KEY`（在 Helm chart 的 values 中是探测器的 `key`，在 `config.env` 中是 `GLOBAL_PROBE_1_KEY`），重启探测器，然后删除新行。
- 或者在旧行上选择 **移动监视器** 并选择新探测器。旧探测器在每个项目中的每个监视器都会一步移动到新探测器上。已经同时在两者上运行的监视器会保留两者。然后删除旧行。

固定密钥，使它不再变化：使用 Helm chart 时，设置探测器的 `key` 或 `existingSecret`，或设置 `gitops: argocd`（请参阅 chart 的 [Argo CD and `helm template`](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/configuration.md#argo-cd-and-helm-template)）。
:::

:::details 监视器提示无法访问私有地址
在你允许之前，探测器会拒绝私有地址。在探测器上设置 `PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=true` 并重启它：参见 [私有网络访问](/docs/self-hosted/private-network-access)。
:::

如果问题仍未解决，请在 [GitHub](https://github.com/oneuptime/oneuptime) 上创建 issue，或 [联系支持](https://oneuptime.com/support)。

## 后续步骤

:::cards
- [创建监视器](/docs/monitor/create-monitor): 选择要检查的内容，以及由哪些探测器检查。
- [入站请求 Ingress](/docs/probe/incoming-request-ingress): 让无法访问互联网的服务通过探测器发送心跳。
- [抓包](/docs/probe/packet-capture): 从控制台捕获探测器看到的流量。
- [私有网络访问](/docs/self-hosted/private-network-access): 让探测器检查私有地址。
:::
