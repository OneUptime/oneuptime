# 自訂探測器

自訂探測器是在你自己的網路中執行的小型代理程式。它會檢查你加入它的監測器（例如內部網站、API 和防火牆後的伺服器），並把結果傳送到 OneUptime。它只透過 HTTPS 建立對外連線，因此你的網路中不需要有任何東西接受來自網際網路的連線。如需在探測器、代理程式、收集器和 Runner 之間做選擇，請參閱 [該用哪一個？](/docs/introduction/which-one#探測器代理程式收集器還是-runner)。

:::cards
- [運作方式](#運作方式): 探測器做什麼，以及 OneUptime 如何知道它正在執行。
- [安裝探測器](#安裝探測器): 在 OneUptime 中建立，用 Docker、Docker Compose 或 Kubernetes 執行，並把它加入監測器。
- [環境變數](#環境變數): 探測器讀取的每個設定及其預設值。
- [診斷已中斷的探測器](#診斷已中斷的探測器): 找出探測器送往 OneUptime 的請求卡在哪裡。
:::

## 運作方式

```mermaid title="自訂探測器做什麼"
sequenceDiagram
    participant P as 自訂探測器
    participant O as OneUptime
    P->>O: 我正在執行<br/>（每分鐘）
    P->>O: 我的哪些監測器<br/>到期了?
    O-->>P: 要檢查的監測器
    Note over P: 在你的網路中<br/>逐一檢查
    P->>O: 傳送結果
    Note over O: 更新狀態，<br/>開啟事件或警示
```

- **探測器向外連線。** 每個請求都從探測器透過 HTTPS 送往 `ONEUPTIME_URL`。網路外部不需要連到探測器。
- **它只檢查自己的監測器。** 探測器向 OneUptime 詢問加入了它的監測器，在每個監測器到期時進行檢查，並把結果傳回。監測器的狀態是否改變，由 OneUptime 根據結果決定。
- **OneUptime 會留意它是否在執行。** 探測器的每個請求都算作存活訊號，探測器至少每分鐘傳送一次。大約三分鐘內沒有任何請求時，探測器會顯示 **已中斷** ，並通知它的擁有者。沒有擁有者的探測器會通知專案擁有者。如需像對待任何故障一樣收到通知，並在恢復前只保留一個事件，請新增 [探測器狀態監控](/docs/monitor/probe-status-monitor)：在探測器頁面上點選 **監測此探測器** 即可建立。

## 開始之前

- **在 OneUptime Cloud 上需要 Growth 方案。** 建立探測器需要它。自行託管的安裝沒有方案限制。
- **建立探測器的權限。** 專案擁有者、專案管理員和專案成員擁有此權限，角色允許建立探測器的任何人也有。
- **要監控的網路中的一台機器。** 它需要 Docker、Docker Compose 或 Kubernetes，一條通往探測器要檢查之服務的路由，以及到 `ONEUPTIME_URL` 的對外 HTTPS。 Outbound HTTPS to the internet is optional: see [When a probe loses its internet access](#when-a-probe-loses-its-internet-access).

## 安裝探測器

:::steps
### 建立探測器

開啟 **監測器 → 設定 → 探測器** ，按一下 **建立探測器** 。填寫 **名稱** 和 **描述** ：兩者都是必填。 **更多欄位** 中有 **探測器標誌** 、 **加入新監測器** （讓每個新監測器一開始就選取此探測器）以及 **標籤** 。

On a self-hosted OneUptime, a master admin can create a global probe instead, which every project can use, in the Admin Dashboard under **Settings > Global Probes**. There, **Add to new monitors**, under **More fields**, starts on: new monitors start with the probe selected, except in a project that turned off **Add global probes to new monitors** on this page. To put the probe on the monitors there are already, pick **Add to Existing Monitors** in its menu, which says how many monitors that is before it adds the probe. It adds it to every monitor a probe checks, but not in those projects, and not to a monitor made for a network device, which keeps its device's probe. A monitor someone took the probe off gets it back.

### 複製它的 ID 和金鑰

探測器需要 ID 和金鑰才能連線。若要複製，請在 **自訂探測器** 表格中開啟探測器的選單，選擇 **顯示 ID 和金鑰** 。能看到該表格的人都能複製探測器的 ID；只有專案擁有者和專案管理員能看到金鑰，他們看到的是 **顯示 ID 和金鑰** ，其他人看到的是 **顯示 ID** 。

專案擁有者和專案管理員也可以按一下探測器：其頁面上的 **Set up your Custom Probe** 卡片會顯示已填好 ID 和金鑰的 Docker 指令。

### 執行探測器

在選好的機器上，用探測器的 ID 和金鑰執行它。如果你自行託管 OneUptime，請把 `ONEUPTIME_URL` 設為你的安裝網址，而不是 `https://oneuptime.com`。

每個 OneUptime 都提供其自身發行版本的安裝指令碼：下面的命令從 `https://oneuptime.com` 下載它，因此在自行架設的 OneUptime 上請把這個位址換成你的 URL。安裝指令碼會先儲存為 `install.sh`，讓你可以在執行前先閱讀它。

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

接著用 `docker compose up -d` 啟動它。
@tab Kubernetes
Put the probe's key in a Secret first, so that the Deployment does not hold it:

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

接著用 `kubectl apply -f oneuptime-probe.yaml` 套用它。
@tab install.sh
```bash
curl -fsSL https://oneuptime.com/install/probe -o install.sh
ONEUPTIME_URL=https://oneuptime.com \
  PROBE_ID=<probe-id> \
  PROBE_KEY=<probe-key> \
  bash install.sh
```
:::

主機網路（`--network host`、`network_mode: host`）讓探測器使用主機本身的網路，包括 IPv6。在不使用主機網路執行之前，請先閱讀 [監控 IPv6 目標](#監控-ipv6-目標)。

Each setup starts the probe again after it crashes and after its host restarts: Docker and Docker Compose with the `unless-stopped` restart policy, which the install script sets too, and Kubernetes with its Deployment. A probe started with an older command, without `--restart`, stays stopped after a reboot: give it the policy with `docker update --restart unless-stopped oneuptime-probe`.

Each setup starts the probe from the image of the release this OneUptime runs, `oneuptime/probe:{{PROBE_IMAGE_TAG}}`, as the install script and the command on the probe's page do, so the probe runs every check OneUptime hands it. These docs name the release of the OneUptime that serves them: on a self-hosted OneUptime, open them there, or copy the command from the probe's page.

不使用主機網路時，例如上方的 Kubernetes Deployment，或 Docker 的橋接網路，探測器的檢查會從主機自身的位址離開機器，而探測器在容器內看不到這個位址。`PROBE_HOST_IP_ADDRESSES` 把這個位址告訴它，讓 [安全事件](/docs/telemetry/security-events) 能將探測器的輪詢、探索與監控檢查認作它自己的工作。Kubernetes Deployment 從 `status.hostIPs` 設定它，其中包含雙堆疊節點的兩個位址；在早於 1.29 的 Kubernetes 上，請使用 `status.hostIP`。在 Docker 橋接網路上，請自行提供主機的位址，例如 `-e PROBE_HOST_IP_ADDRESSES=192.168.1.20`。

The Kubernetes Deployment also sets `enableServiceLinks: false`. Otherwise Kubernetes gives the probe a variable for every Service in its namespace, and one called `redis`, `database` or `clickhouse` gives it a value such as `REDIS_PORT=tcp://10.96.12.7:6379` under the name of a OneUptime setting: the probe ignores it and says so in its log. With its 2Gi memory limit, the probe runs one synthetic check at a time: [Synthetic Monitor](/docs/monitor/synthetic-monitor) says what more checks at once need. Kubernetes restarts the probe when `/status/live` stops answering, and counts it ready once `/status/ready` says it has connected to OneUptime.

### 確認它已連線

一兩分鐘內， **自訂探測器** 表格中探測器的 **狀態** 會變成 **已連線** 。如果仍是 **已中斷** ，原因寫在探測器的記錄中：請參閱 [診斷已中斷的探測器](#診斷已中斷的探測器)。

### 讓探測器檢查監測器

探測器只檢查加入了它的監測器。新監測器在 **建立監測器** 的 **探測器與間隔** 步驟中選擇探測器。對於既有的監測器，開啟它並前往 **設定 → 探測器與間隔** 。該頁面有三張卡片：

- **監測間隔** ：監測器的每個探測器檢查它的頻率。選擇間隔後會立即儲存。合成、Custom Code 和 SSL 憑證監測器提供 5 分鐘或更長的間隔；已經使用更短間隔或透過 API 設定排程的監測器會保留原設定，並顯示在清單中。
- **探測器** ：按一下 **新增探測器** ，選擇你的自訂探測器。若要讓某個探測器不再檢查此監測器，可在該列選單中用 **編輯** 關閉它，或刪除該列。
- **探測器一致性** ：監測器狀態改變前，需要有多少個探測器看到相同的結果，填入句子「一致的探測器達到 ... 時變更此監測器的狀態」中。留空表示全部。只有已啟用且已連線的探測器參與，因此比它們更大的數字也表示全部。離開輸入方塊或按 **Enter** 時會儲存該數字。

探測器不檢查的監測器（手動、傳入請求、傳入郵件、伺服器、網路設備和遙測監測器）沒有探測器與間隔頁面。
:::

> [!TIP]
> 需要檢查私有位址（例如 `http://10.0.0.5/health`）的探測器需要 `PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=true`。在你允許之前，探測器會拒絕私有位址：請參閱 [私有網路存取](/docs/self-hosted/private-network-access)。 如果不需要在主機連接埠被動接收 Syslog 或流量資料，請設定 `PROBE_SYSLOG_RECEIVER_ENABLED=false` 與 `PROBE_NETFLOW_RECEIVER_ENABLED=false`（或使用伺服器提供的 `/install/probe` 指令碼，它預設會關閉這兩個監聽器）。

## 更新探測器

A probe runs the release of the image it was started from. To update it, start it again with the same probe ID and key from the image of the release OneUptime runs, `oneuptime/probe:{{PROBE_IMAGE_TAG}}`. The `oneuptime/probe:release` image is always the newest release, which can be newer than a self-hosted OneUptime.

A probe of a server that follows the stable channel can run `oneuptime/probe:stable`, the newest stable release, instead: see [Release channels](/docs/installation/upgrading#release-channels).

:::tabs
@tab Docker
```bash
docker pull oneuptime/probe:{{PROBE_IMAGE_TAG}}
docker rm -f oneuptime-probe
```

然後再次執行[執行探測器](#執行探測器)中的指令。
@tab Docker Compose

Set the probe's `image` in `docker-compose.yml` to `oneuptime/probe:{{PROBE_IMAGE_TAG}}`, then:

```bash
docker compose pull oneuptime-probe
docker compose up -d oneuptime-probe
```
@tab Kubernetes
```bash
kubectl set image deployment/oneuptime-probe oneuptime-probe=oneuptime/probe:{{PROBE_IMAGE_TAG}}
```

Write the same image in `oneuptime-probe.yaml`, so that applying the file again keeps it.
@tab install.sh
```bash
./oneuptime-probe/update.sh
```

`update.sh` is in the probe's folder, `./oneuptime-probe` unless you set `ONEUPTIME_PROBE_DIR`. It asks OneUptime which release it runs, starts the probe from that release's image and writes the release into the probe's `.env`. When OneUptime cannot be reached, it changes nothing and says so. For a probe installed before the install script wrote `update.sh`, run `install.sh` again with the same ID and key.

To keep the probe on OneUptime's release with nobody running `update.sh`, set `ONEUPTIME_PROBE_DAILY_UPDATE=true` when you run `install.sh`: it adds `update.sh` to the crontab of the user who runs it, once a day.
:::

探測器的頁面在 **探測器狀態** 下顯示它執行的版本。早於 17.1.0 的探測器無法產生[一次性驗證碼密鑰](/docs/monitor/monitor-secrets#使用一次性驗證碼登入)的驗證碼：它的頁面會說明這一點，它檢查的監測器的表單也會。過舊而無法傳送 JSON 陣列、單一值或文字形式的 API 監測器請求本文的探測器也是如此。

A probe on a later release than OneUptime, such as one started from `oneuptime/probe:release` before a self-hosted OneUptime was upgraded to it, says so on its page too, with the image of OneUptime's release to start it from.

當探測器落後 OneUptime 一個或更多主要版本時，它的擁有者會收到一次通知，說明它缺少什麼，並附上本節的連結；沒有擁有者的探測器會通知專案擁有者。只有當它落後於更新的主要版本，或在更新後再次落後時，才會再次通知他們。每個人在 **使用者設定 → 通知設定** 下的 **探測器落後一個主要版本** 中選擇接收方式：預設透過電子郵件。只落後幾個次要版本的探測器會在其頁面上顯示，不會通知任何人。

## 探測器回報時傳送的內容

Every request the probe sends carries its ID and key, the release it runs and what it can do, and once a minute it checks in with the addresses it knows itself by and what went wrong on it since its last check-in. Nothing else about your network is sent, beyond the results of its checks and what its warnings and errors say.

| 欄位 | 傳送時機 | OneUptime 如何使用 |
| --- | --- | --- |
| `probeVersion` | 每個請求 | 保存探測器執行的版本。它的頁面與 **自訂探測器** 會在它比 OneUptime 舊時顯示出來，並在它落後一個主要版本時通知其擁有者一次。 |
| `probeCapabilities` | 每個請求 | 只把探測器能做的工作交給它。需要較新探測器才能執行的檢查會失敗，並附一句提示更新探測器。 |
| `probeInterfaceAddresses` | 每分鐘一次 | 保存探測器網路介面上的位址，以及 `PROBE_HOST_IP_ADDRESSES` 提供給它的位址。[安全事件](/docs/telemetry/security-events) 據此在您的網路流量中辨識探測器自身的輪詢、探索與監控檢查，封鎖清單也從不封鎖這些位址。迴路、連結本機與多點傳送位址不會保留。 |
| `recentProblems` | With a check-in, when there is something new | Keeps for 24 hours, in Valkey only, the warnings and errors the probe logged (the last 50 at most), each time it could not reach OneUptime, and the settings it printed at startup, sent once and then every hour. Keys and passwords are hidden, as in its log. Its page shows them under **Recent Problems** and **Startup Settings** to Project Owners and Project Admins. Not sent when the probe was started with `PROBE_SEND_RECENT_LOGS=false`. |

OneUptime 也會保存探測器回報時所用的位址，即 OneUptime 看到的位址：如果您的網路有 NAT，就是 NAT 的位址。探測器的頁面會在 **探測器狀態** 下，以 **回報位址** 與 **介面位址** 向能讀取該探測器的人顯示這兩項，尚未回報過的探測器則兩項都不顯示。

探測器對自身位址的說法只是它的片面之詞，任何持有其金鑰的人都能宣稱任何位址。因此安全事件從不僅憑位址就把流量擱置：它到達的每個主機與連接埠也必須是探測器被設定要到達的，超出的部分都會被回報，並註明該探測器。

## 透過 Proxy 連線

如果探測器必須經過 Proxy 才能連到 OneUptime 或它檢查的網站，請把 Proxy 的位址告訴它：

| 變數 | 作用 |
| --- | --- |
| `HTTPS_PROXY_URL` | HTTPS 位址使用的 Proxy，包括 OneUptime 本身和大多數網站。 |
| `HTTP_PROXY_URL` | 一般 HTTP 位址使用的 Proxy。 |
| `NO_PROXY` | 探測器直接連線的主機，以逗號分隔。 |

Proxy 位址寫成 `http://proxy.example.com:8080`；如果 Proxy 需要使用者名稱和密碼，則寫成 `http://username:password@proxy.example.com:8080`。大多數 Proxy 兩種位址都能處理，所以請把兩個變數設為同一個 URL。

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

會經過 Proxy 的內容：

- **探測器本身送往 OneUptime 的請求。**
- **監測器的 HTTP 檢查** ：Website、API、外部狀態頁面、Custom Code、SSL 憑證、合成和網域監測器。SSL 憑證和合成監測器使用 `HTTPS_PROXY_URL`，只設定了 `HTTP_PROXY_URL` 時則使用它。
- **不包括其他檢查。** Ping、Port、DNS、SNMP 等非 HTTP 的檢查會直接連線。

A `NO_PROXY` entry is a host name (`api.internal`), a domain with a leading dot or `*.` for every name under it (`.internal.example.com`), either of them with a `:port`, an address (`10.0.0.5`, `fd00::5`), an address range (`10.0.0.0/8`, `fd00::/8`), or `*` for everything. A range matches a monitor whose URL holds an address in it, not a host name that resolves into it: list such names too. Every monitor reads the list the same way, and the probe logs a warning at startup for each entry it cannot read, which it ignores. The lowercase names `http_proxy`, `https_proxy` and `no_proxy`, and `HTTP_PROXY` and `HTTPS_PROXY`, work too.

## 監控 IPv6 目標

只有探測器本身的網路有 IPv6 時，它才能監控 IPv6 目標：

- **使用 `--network host` 的 Docker，或使用 `network_mode: host` 的 Compose** （上面的設定）：探測器共用主機的網路，因此只有主機有 IPv6 時它才有。
- **Docker 橋接網路** （不使用主機網路時得到的網路）：沒有 IPv6，除非為該網路開啟了 IPv6（見下文）。
- **Kubernetes** ：只有在雙重堆疊或純 IPv6 叢集上，Pod 才有 IPv6。

若要檢查，可在探測器內部 ping 一個公開的 IPv6 位址：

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

`1 received` 表示探測器可以連到 IPv6 目標。如果探測器沒有可用的 IPv6，`ping` 會立即失敗，錯誤會說明原因：

| 錯誤 | 意義 |
| --- | --- |
| `Network is unreachable` | 探測器的網路沒有 IPv6 路由：沒有 IPv6 的 Docker 橋接網路、僅 IPv4 的 Kubernetes 叢集，或沒有 IPv6 連線的主機。 |
| `Cannot assign requested address` | 探測器的網路命名空間中關閉了 IPv6。請檢查 `net.ipv6.conf.all.disable_ipv6` 和 `net.ipv6.conf.lo.disable_ipv6`：在探測器內執行 `cat /proc/sys/net/ipv6/conf/all/disable_ipv6`，關閉時會輸出 `1`。使用主機網路時，這些是主機的設定。 |
| `Address family not supported by protocol` | 核心以 `ipv6.disable=1` 開機，因此這台機器完全沒有 IPv6。請從核心命令列中移除它並重新開機，或在另一台機器上執行探測器。 |

在每種情況下都沒有傳送任何內容到目標，因此探測器無法判斷它是否正常。檢查仍會失敗，但 Ping 監測器的失敗原因會指出是探測器的問題，而不是說目標沒有回應：

```text
This probe cannot send IPv6 traffic (ping6: connect: Cannot assign requested address), so 2001:db8::1 was never contacted. The probe has no usable IPv6 address or route; this says nothing about whether 2001:db8::1 is up. Monitor IPv6 destinations from a probe that has IPv6 connectivity.
```

隨失敗一起記錄的網路路徑會顯示 `Traceroute could not run: this probe cannot send IPv6 traffic (...)`。請修好探測器的網路，或把監測器移到有 IPv6 的探測器上。

### 不使用主機網路時的 IPv6

如果無法使用主機網路，請把探測器接到開啟了 IPv6 的 Docker 網路。主機本身仍然需要 IPv6。

```bash
docker network create --ipv6 oneuptime-probe-ipv6
docker run --name oneuptime-probe --network oneuptime-probe-ipv6 --restart unless-stopped -e PROBE_KEY=<probe-key> -e PROBE_ID=<probe-id> -e ONEUPTIME_URL=https://oneuptime.com -d oneuptime/probe:{{PROBE_IMAGE_TAG}}
```

Docker Engine 27 及更新版本會為該網路選擇一個 IPv6 子網路，並把探測器的對外 IPv6 偽裝在主機位址之後。較舊的版本需要明確的 IPv6 子網路（例如 `docker network create --ipv6 --subnet fd00:0:0:1::/64 oneuptime-probe-ipv6`），以及 `/etc/docker/daemon.json` 中的 `"ip6tables": true` 和 `"experimental": true`。使用 Docker Compose 時，請移除 `network_mode: host`，並在探測器的網路上設定 `enable_ipv6: true`。

## 探索掃描中的 NetBIOS 名稱查詢

開啟了 **查詢 Windows 名稱（NetBIOS）** 的 [網路探索掃描](/docs/monitor/network-device-monitor) 會從探測器向每台沒有 SNMP 系統名稱的主機傳送 NetBIOS 名稱查詢（NBSTAT）。對於使用它的掃描，請允許以下流量：

- **查詢哪些主機：** 既沒有 SNMP 系統名稱也沒有反向 DNS 名稱（PTR）的已探索主機，且只查詢私有位址（`10.0.0.0/8`、`172.16.0.0/12`、`192.168.0.0/16`）或電信級 NAT 位址（`100.64.0.0/10`）。永遠不會查詢公開位址；如果從探測器進行的反向 DNS 查詢傳回了名稱，也不會向該主機傳送查詢。反向查詢失敗、逾時，或因查詢時間預算用完而被略過的主機，即使有 PTR 記錄，仍可能被查詢。
- **對外：** 從探測器上一個臨時（隨機、高編號）來源連接埠送往這些主機 UDP 連接埠 137 的 UDP。上面的 Proxy 設定不適用於它。
- **對內：** 從每台主機的 UDP 連接埠 137 回到該臨時連接埠的回應。具狀態的防火牆會自動放行。沒有回應時，這些主機仍以 IP 位址命名。

此查詢不需要額外的容器 capability，在 Kubernetes Pod 網路中也能運作。每次掃描最多查詢 2,000 台主機（`PROBE_DISCOVERY_NETBIOS_MAX_HOSTS` 可提高到 4,000），對未回應的主機再傳送一次查詢，以每秒約 100 個的速度傳送查詢，並在依此工作量決定的時間限制處停止 - 完整查詢 2,000 台主機約需 54 秒，任何情況下都不超過兩分鐘。無論掃描如何設定，全域探測器都不會傳送 NetBIOS 查詢，所以需要 NetBIOS 名稱的掃描請從自訂探測器執行。新掃描預設開啟此選項。對大量主機傳送 NBSTAT 查詢可能觸發入侵偵測規則，因此在意這一點的網路上請關閉它，或事先告知你的資安團隊。

## 環境變數

探測器在啟動時從環境中讀取設定：修改後請重新啟動探測器。探測器無法讀取的數字，或超出變數允許範圍的數字，會被忽略並改用預設值；封包擷取的上限則會被調整到其範圍之內。

### 必填

| 變數 | 說明 |
| --- | --- |
| `PROBE_KEY` | 探測器的金鑰，來自 **顯示 ID 和金鑰** 。沒有它，探測器在啟動時就會停止。 |
| `PROBE_ID` | 探測器的 ID，來自 **顯示 ID 和金鑰** 。沒有它，探測器在啟動時就會停止。 |
| `ONEUPTIME_URL` | OneUptime 的位置：`https://oneuptime.com`，或你自己安裝的網址。沒有它，探測器在啟動時就會停止。 |

### 檢查監測器

| 變數 | 預設值 | 作用 |
| --- | --- | --- |
| `PROBE_MONITORING_WORKERS` | `10` | 探測器同時檢查的監測器批次數。 |
| `PROBE_MONITOR_FETCH_LIMIT` | `50` | 一個批次中的監測器數量。 |
| `PROBE_MONITOR_RETRY_LIMIT` | `3` | 監測器檢查首次失敗後的重試次數，在步驟沒有設定自己的重試次數時使用，因此最多嘗試 4 次。`0` 會關閉重試。 |
| `PROBE_MONITOR_CHECK_TIMEOUT_IN_MS` | `900000` | 檢查一個監測器的期限，超過後放棄本次檢查並在下一個週期重試。提高合成指令碼逾時時，預設值也會隨之增加，因此指令碼永遠不會被中途截斷。 |
| `PROBE_SYNTHETIC_MONITOR_SCRIPT_TIMEOUT_IN_MS` | `60000` | 合成監測器指令碼的逾時時間，單位為毫秒。 |
| `PROBE_SYNTHETIC_MONITOR_CHROMIUM_SANDBOX_ENABLED` | `false` | 設為 `true` 後，合成監測器中的 Chromium 會在它自己的沙箱中執行。只有在探測器的容器使用允許沙箱的 seccomp 設定檔（例如 Playwright 的設定檔）執行時才開啟它：沒有這樣的設定檔，Chromium 無法啟動。關閉時，探測器會在啟動時記錄一則警告。 |
| `PROBE_SYNTHETIC_MONITOR_MAX_QUEUE_SIZE` | `16` | 此探測器停止繼續領取任務前，等待瀏覽器空位的合成監測器執行數量上限，最小值為 1。預設為探測器合成並行數的 4 倍（至少為 4）。 |
| `PROBE_CUSTOM_CODE_MONITOR_SCRIPT_TIMEOUT_IN_MS` | `60000` | Custom Code 監測器指令碼的逾時時間，單位為毫秒。 |
| `PROBE_ALLOW_PRIVATE_NETWORK_MONITORS` | `false` | 設為 `true` 後，此探測器上的 Website、API、外部狀態頁面 和 Custom Code 監測器可以連到私有位址。請參閱 [私有網路存取](/docs/self-hosted/private-network-access)。 |
| `PROBE_CERTIFICATE_REVOCATION_CHECK_ENABLED` | `true` | 此探測器上的 SSL 憑證、Website 和 API 監測器會像瀏覽器一樣，詢問憑證的簽發者是否已撤銷該憑證。設為 `false` 可停止詢問，例如在無法存取網際網路的探測器上。探測器無法連到的簽發者永遠不會被當作撤銷：對於每個無法連到的回應程式，探測器大約每 5 分鐘會等待幾秒。請參閱 [SSL 憑證監控](/docs/monitor/ssl-certificate-monitor)。 |
| `PROBE_CRL_CACHE_MAX_MB` | `64` | 此探測器保存憑證撤銷清單（CRL）所用的記憶體，單位為 MB，最小值為 1。每個 CRL 會保存到其簽發者的下一次更新，最長 1 小時，之後只有在它有變更時才會重新下載。如果你的監測器使用的 CRL 放不下，探測器會提前重新下載其中一些，並且每小時最多記錄一次警告日誌。 |
| `PROBE_NETWORK_DEVICE_POLL_CONCURRENCY` | `25` | 探測器同時輪詢的網路裝置數量。輪詢裝置很多的探測器可以調高它。 |
| `PROBE_MAX_CONCURRENT_TRACEROUTES` | `8` | 探測器在網路監測器檢查失敗後同時執行路由追蹤的最大數量，範圍為 1 到 64。 |
| `PROBE_HOLD_RESULTS_WHEN_OFFLINE` | `true` | Set to `false` to report every failed check of a public address while the probe has lost the internet access it had, instead of holding its result until the probe is back. See [When a probe loses its internet access](#when-a-probe-loses-its-internet-access). |

合成監測器執行時的限制（同時執行的數量、記憶體和磁碟）請見 [合成監控](/docs/monitor/synthetic-monitor) 頁面。

### 與 OneUptime 通訊

| 變數 | 預設值 | 作用 |
| --- | --- | --- |
| `HTTP_PROXY_URL`、`HTTPS_PROXY_URL`、`NO_PROXY` | 無 | Proxy 設定：請參閱 [透過 Proxy 連線](#透過-proxy-連線)。 |
| `PROBE_API_REQUEST_TIMEOUT_IN_MS` | `45000` | 探測器送往 OneUptime 的每個請求的期限。 |
| `PROBE_API_SLOW_REQUEST_THRESHOLD_IN_MS` | `10000` | 送往 OneUptime 的請求慢於此值時記錄警告。 |
| `PROBE_HOST_IP_ADDRESSES` | 無 | 不使用主機網路的探測器的主機 IP 位址，以逗號分隔：每次回報時與探測器自身的位址一起列出。請參閱 [執行探測器](#執行探測器)。 |
| `PROBE_INGEST_BATCH_SIZE` | `50` | 探測器在單次批次請求中傳送給 OneUptime 的最大檢查結果數，範圍 1 到 200。 |
| `PROBE_INGEST_FLUSH_INTERVAL_MS` | `300` | 探測器傳送未滿批次檢查結果前的最長等待時間（毫秒），範圍 0 到 10000。 |
| `PROBE_INGEST_MAX_QUEUE_SIZE` | `2000` | OneUptime 忙碌時探測器在記憶體中暫存的最大未傳送檢查結果數，範圍 1 到 50000。 |
| `PROBE_NETWORK_DEVICE_INGEST_BATCH_SIZE` | `25` | 探測器在單次批次請求中傳送給 OneUptime 的最大網路裝置輪詢結果數，範圍 1 到 100。 |
| `PROBE_NETWORK_DEVICE_INGEST_FLUSH_INTERVAL_MS` | `500` | 探測器傳送未滿批次網路裝置輪詢結果前的最長等待時間（毫秒），範圍 0 到 10000。 |
| `PROBE_NETWORK_DEVICE_INGEST_MAX_QUEUE_SIZE` | `1000` | OneUptime 忙碌時探測器在記憶體中暫存的最大未傳送網路裝置輪詢結果數，範圍 1 到 20000。 |
| `PROBE_SEND_RECENT_LOGS` | `true` | Set to `false` to send none of the warnings and errors the probe logs, the times it could not reach OneUptime, or its startup settings with its check-ins: they stay in its own log. See [What a probe sends when it checks in](#探測器回報時傳送的內容). |

### 網路探索

| 變數 | 預設值 | 作用 |
| --- | --- | --- |
| `PROBE_DISCOVERY_SCAN_TIMEOUT_IN_MS` | `5400000`（90 分鐘） | 一輪網路探索掃描的期限，超過後放棄，並將掃描回報為失敗。 |
| `PROBE_DISCOVERY_PROGRESS_INTERVAL_IN_MS` | `30000` | 進行中的探索掃描上傳已找到主機的頻率，讓長時間的掃描也能顯示進度，其設備也能在掃描完成前匯入。最小值 `5000`。 |
| `PROBE_DISCOVERY_SCAN_CONCURRENCY` | `0` | 一輪探索掃描同時探測的位址數量（固定值）。不設定（或設為 `0`）時，會依掃描目標自動決定；除非探測器容器特別小或特別大，這正是你需要的。 |
| `PROBE_DISCOVERY_REVERSE_DNS_BUDGET_IN_MS` | `0` | 為掃描找到的主機查詢反向 DNS 名稱（PTR）的時間限制，單位為毫秒。見下文。 |
| `PROBE_DISCOVERY_NETBIOS_MAX_HOSTS` | `0` | 一次掃描的 NetBIOS 查詢最多可詢問的主機數。見下文。 |
| `PROBE_DISCOVERY_MAX_CONCURRENT_SCANS` | `4` | 此探測器上同時執行的獨立探索掃描的最大數量，範圍 1 到 16。見下文。 |

`PROBE_DISCOVERY_REVERSE_DNS_BUDGET_IN_MS`：不設定（或設為 `0`）時，依主機數量決定限制：約 860 台主機以內為 60 秒，隨主機數增加，最多 10 分鐘。可設為 1000 到 1200000。查詢未能及時涵蓋的主機不會取得反向 DNS 名稱（除非 SNMP 或 NetBIOS 為其命名，否則依 IP 位址列出），掃描的狀態訊息會說明遺漏了多少。逾時或失敗的查詢會在限制內重試一次，並依序詢問探測器的每個名稱伺服器。對於位在慢速 DNS 伺服器後的大型網路，請調高此值。

`PROBE_DISCOVERY_NETBIOS_MAX_HOSTS`：對於開啟了 NetBIOS 名稱的掃描，查詢會詢問每台沒有 SNMP 系統名稱的主機，沒有反向 DNS 名稱的主機優先。不設定（或設為 `0`）時維持內建上限 2,000；可設為 1 到 4000。超出上限的主機不會被詢問，掃描的狀態訊息會說明數量。調高它也會延長查詢時間（時間限制據此決定：4,000 台主機約 104 秒），並在網路上傳送更多 NBSTAT 資料包，而入侵偵測規則會留意這些資料包。

`PROBE_DISCOVERY_MAX_CONCURRENT_SCANS`：只要還有容量，探測器每分鐘會檢查是否有其他待處理的掃描，因此一個長時間的掃描不會阻塞其他所有掃描。所有位置都被佔用時，其他掃描會保持待處理，直到有位置空出。每個掃描都有自己的主機並行數，因此資源用量會隨這兩個設定成長；對於小型容器，請降低其中任一限制。設為 1 時掃描會依序逐一執行。

在把自訂探測器升級為使用並行探索之前，請先升級 OneUptime 伺服器。伺服器必須能排除探測器仍在執行的掃描，這樣編輯執行中的掃描時，其新設定才能安全地排入佇列。將升級後的探測器連線到舊伺服器時，請在伺服器升級之前設定 `PROBE_DISCOVERY_MAX_CONCURRENT_SCANS=1`。

### 封包擷取

| 變數 | 預設值 | 作用 |
| --- | --- | --- |
| `PROBE_PACKET_CAPTURE_ENABLED` | 關閉 | 設為 `true` 後，擁有權限的人可以從儀表板在此探測器上啟動封包擷取。擷取還需要主機網路和 `NET_RAW` capability。請參閱 [封包擷取](/docs/probe/packet-capture)。 |
| `PROBE_PACKET_CAPTURE_MAX_DURATION_IN_SECONDS` | `1800` | 此探測器執行的最長封包擷取，範圍 5 到 1800。 |
| `PROBE_PACKET_CAPTURE_MAX_FILE_SIZE_IN_MB` | `25` | 此探測器產生的最大擷取檔案，範圍 1 到 25。 |

### 探測器監聽的內容

除非你開啟某個監聽器，或保留預設開啟的監聽器，否則探測器只會建立對外連線：

| 監聽器 | 設定 | 預設值 | 了解更多 |
| --- | --- | --- | --- |
| 傳入請求和心跳 | `PROBE_INGRESS_PORT` | 關閉 | [傳入請求 Ingress](/docs/probe/incoming-request-ingress) |
| SNMP Trap | `PROBE_SNMP_TRAP_RECEIVER_ENABLED` | 開啟，UDP 162 | [網路設備監控](/docs/monitor/network-device-monitor) |
| Syslog | `PROBE_SYSLOG_RECEIVER_ENABLED` | 開啟，UDP 和 TCP 5140 | [網路事件](/docs/monitor/network-events) |
| NetFlow、IPFIX 和 sFlow | `PROBE_NETFLOW_RECEIVER_ENABLED` | 開啟，UDP 2055、4739 和 6343 | [網路流量](/docs/monitor/network-traffic) |
| 健康檢查 | `PORT` | 開啟，TCP 3874 | `/status/live` 和 `/status/ready` |

在容器中，只有使用主機網路或發佈連接埠時，其他機器才能連到該連接埠。

Syslog 接收器每分鐘最多轉送 `PROBE_SYSLOG_RATE_LIMIT_PER_MINUTE` 則訊息，預設 `600` 則。超過後，它仍會轉送它讀取為網路事件的訊息，最多再轉送同樣多的數量，捨棄其餘的訊息，並記錄捨棄了多少則。

`PROBE_NAME` 和 `PROBE_DESCRIPTION` 只由使用 `REGISTER_PROBE_KEY` 自行註冊的探測器讀取，例如自行託管的安裝為所有專案執行的探測器。自訂探測器的名稱和描述取自儀表板。

## 疑難排解

### 診斷已中斷的探測器

當探測器送往 OneUptime 的請求不再成功時，探測器會被標記為 `Disconnected`。探測器的記錄會說明每個失敗請求卡在哪裡，因此很少需要猜測。

Once the probe reaches OneUptime again, you can read the same on its page, without a shell on its host. **Recent Problems** says from when to when it could not reach OneUptime, how many requests failed, where they stalled and how its connectivity self-test went, and lists the warnings and errors it logged. **Startup Settings** shows the environment block it printed at startup. Both are shown to Project Owners and Project Admins, for 24 hours; a global probe's are under **OneUptime Health > Global Probes** in the Admin Dashboard. While the probe cannot reach OneUptime it can send nothing, so read its log.

:::steps
#### 閱讀啟動時印出的環境資訊區塊

Every probe prints one JSON block at boot with the OneUptime URL it is using, its request deadline, its proxy settings, the DNS resolvers it inherited, the Node/OS version, and whether TLS verification has been disabled. Its page shows it under **Startup Settings**. Include this block whenever you report a problem.

#### 找到失敗報告

每個送往 OneUptime 的失敗請求都會記錄一個包含 `stalledAt` 和 `whatThisMeans` 的區塊。`stalledAt` 是請求始終沒能通過的階段：

| `stalledAt` | 意義 |
| --- | --- |
| `SocketAssignment` | 沒有任何東西離開這台機器。通訊端集區已滿，或設定的 Proxy 始終沒有建立 CONNECT 通道。 |
| `TcpConnect` | 機器送出了 SYN，卻沒有收到任何回應：防火牆或資安設備正在丟棄封包，或主機無法連線。 |
| `TlsHandshake` | TCP 已連線，TLS 始終沒有完成。通常是檢查 TLS 的中間設備所致。 |
| `RequestSend` | 已連線，但請求始終沒有完整寫出：對方停止了讀取。 |
| `WaitingForServerResponse` | 請求已送達，伺服器卻沒有傳回任何內容。 **探測器的網路沒有問題** ：請檢查 OneUptime 伺服器、它的負載平衡器和反向 Proxy。 |
| `ResponseBody` | 伺服器開始回應，卻在中途停住了。 |
| `Unknown` | 探測器無法判斷請求停在了哪裡。接下來請閱讀下方的連線自我測試。 |

同一個區塊也會回報 `deadlineOverrunInMs`。如果 45000ms 的期限在實際時間上用了遠超過 45000ms，表示是探測器處理程序本身被阻塞了：在排查網路之前，請先檢查區塊中的 `probeProcess.eventLoopMaxDriftInMs`。

#### 閱讀連線自我測試

連續失敗三次後，探測器會逐層測試同一台伺服器（依序為 DNS、TCP、TLS，然後是一次真實的 HTTP 往返），並記錄每個階段及其耗時。第一個失敗的階段就是答案。設定了 Proxy 時，探測器測試的是到 Proxy 的那一段，因為那是它實際經過的唯一一段。此測試最多每五分鐘執行一次。

#### 在請求失敗之前留意慢速請求

成功但耗時超過 `PROBE_API_SLOW_REQUEST_THRESHOLD_IN_MS` 的請求會連同耗時一起記錄。開始記錄 20 秒請求的探測器，正在逼近 45 秒的期限。
:::

在 OneUptime 伺服器端，回應緩慢的探測器請求，或在傳送回應前探測器已放棄的請求，也會連同探測器的 id 一起被記錄。把這兩份記錄放在一起，就能看出問題出在連線的哪一端。

### 探測器落後

當探測器的監測器在檢查時間過後等待超過 1 分鐘、因而檢查頻率低於設定時，探測器為 **落後**。此時 **自訂探測器** 表格中探測器的 **狀態** 會顯示落後多久，例如 15 分鐘：即等待最久的監測器在檢查時間過後已等待的時長。探測器頁面的 **監測器檢查** 也會顯示這一點，以及從何時開始。對於自行託管的 OneUptime 自己執行的探測器，管理員儀表板中的 OneUptime 健康狀態也會提示這一點，以及落後多久、從何時開始。 它輪詢的網路裝置也是如此：當裝置在輪詢時間過後等待超過 1 分鐘時，探測器的 **狀態** 也會顯示 **落後**，探測器頁面會顯示 **網路裝置輪詢**，以及落後多久、從何時開始。此時排隊等候的裝置會保持其監測器的狀態，而不會變為離線，並且會通知探測器的擁有者一次：請參閱[網路設備監控](/docs/monitor/network-device-monitor#一次一台裝置)。全域探測器落後時會通知主要管理員，[探測器狀態監控](/docs/monitor/probe-status-monitor) 可以在你自己的探測器落後時發出警示。

探測器也可能因為 OneUptime 沒有把工作分派給它而落後：OneUptime 的 App 副本對大多數探測器的工作請求都回覆忙碌，所有探測器會同時落後。此時探測器頁面會說明這一點以及從何時開始，而不是告訴你要在探測器上變更什麼。探測器上無需做任何變更，一旦 OneUptime 重新分派工作，它就會趕上進度。在自行託管的 OneUptime 上，管理員儀表板中的 OneUptime 健康狀態會列出這些 App 副本的名稱，並說明該怎麼做，首先是重新啟動它們。主要管理員會透過 [故障通知](/docs/emails/email-providers#在電子郵件或探測器停止時收到通知) 收到通知，這些副本也會各自在日誌中寫入一行 `Probe alarm:`。

探測器一次最多檢查 `PROBE_MONITORING_WORKERS` × `PROBE_MONITOR_FETCH_LIMIT` 個監測器（預設 10 個），一有空位就會請求更多。它在每分鐘的同一時刻請求監測器；當處理到期的監測器拖到下一分鐘時，它此後會在每分鐘中更早的時刻請求，因此它的監測器仍會每分鐘檢查一次。當到期的監測器多於它能檢查的數量時，例如很多檢查一直執行到逾時，它就會落後。要讓它趕上來：

- 更新探測器。較舊的探測器每分鐘只請求一次監測器，因此每分鐘最多檢查 `PROBE_MONITORING_WORKERS` × `PROBE_MONITOR_FETCH_LIMIT` 個監測器。
- 讓它一次檢查更多監測器：調高 `PROBE_MONITORING_WORKERS`，然後重新啟動探測器。對於自行託管的 OneUptime 執行的探測器，在 Docker Compose 中是 `config.env` 裡的 `GLOBAL_PROBE_1_MONITORING_WORKERS`（名稱由 `GLOBAL_PROBE_2_NAME` 設定的探測器則是 `GLOBAL_PROBE_2_MONITORING_WORKERS`），在 Helm chart 中是值裡該探測器的 `monitoringWorkers`。
- 給它更多 CPU 和記憶體，或用相同的 `PROBE_ID` 和 `PROBE_KEY` 再執行一個副本：副本會分擔它的監測器。

探測器一次最多輪詢 `PROBE_NETWORK_DEVICE_POLL_CONCURRENCY` 台網路裝置（預設 25 台），一有空位就會請求更多。當到期的裝置多於它能輪詢的數量時，例如很多裝置沒有回應、輪詢一直執行到逾時，它就會落後。要讓它趕上來：

- 更新探測器。舊版探測器每分鐘只請求一次裝置，因此每分鐘最多輪詢 `NETWORK_DEVICE_POLL_FETCH_LIMIT` 台裝置（預設 250 台）。
- 讓它一次輪詢更多裝置：調高 `PROBE_NETWORK_DEVICE_POLL_CONCURRENCY`，然後重新啟動探測器。對於自行託管的 OneUptime 執行的探測器，使用 Docker Compose 時是 `config.env` 中的 `GLOBAL_PROBE_1_NETWORK_DEVICE_POLL_CONCURRENCY`（名稱由 `GLOBAL_PROBE_2_NAME` 設定的探測器則是 `GLOBAL_PROBE_2_NETWORK_DEVICE_POLL_CONCURRENCY`），使用 Helm chart 時是 values 中該探測器的 `networkDevicePollConcurrency`。
- 給它更多 CPU 和記憶體，或用相同的 `PROBE_ID` 和 `PROBE_KEY` 再執行一個副本：副本會分擔它的裝置。
- 把它的一部分裝置移到另一個探測器。

在它的裝置輪詢落後期間，它的頁面會顯示它每分鐘輪詢多少台裝置、要依設定的頻率輪詢每台裝置需要輪詢多少台，以及要跟上進度應把 `PROBE_NETWORK_DEVICE_POLL_CONCURRENCY` 設為多少、執行多少個副本。它的擁有者收到的通知也會說明同樣的內容。對於自行託管的 OneUptime 自己執行的探測器，管理員儀表板中的 OneUptime 健康狀態會說明應設定什麼。

### When a probe loses its internet access

A probe that reaches the internet checks that it still does when it starts and every ten minutes: it asks google.com, facebook.com, microsoft.com, youtube.com and apple.com over HTTPS, through its proxy settings. When it reached one of them and now reaches none, it has lost its way out (a firewall or proxy change, a DNS resolver failing on its host, a NAT gateway outage), and every check of a public address fails with it. The probe then:

- logs one line saying so, and reports when and why with its check-ins: OneUptime Health in the Admin Dashboard names it, and a custom probe's page says so under **Internet Access**;
- holds the results of its failed checks of public addresses until it reaches the sites again, as OneUptime Cloud's probes do, so their monitors keep their status instead of all going down at once. A failed check asks the sites again, so holding starts with the first one. Checks of private addresses (RFC 1918, CGNAT and IPv6 unique-local addresses, single-label names, names ending in `.local` or `.internal`, and names that resolve to such addresses) are still reported, and so is every Test Monitor run.

Set `PROBE_HOLD_RESULTS_WHEN_OFFLINE=false` to report every failed check as it is. A probe that has not reached any of these sites since it started, such as one in an air-gapped network, never holds a result: it reports every check as it always did.

When more than one probe checks the same monitors, OneUptime also names a probe that fails what the others pass: more than 80% of its checks of at least 10 monitors that another probe saw up in the last 10 minutes. OneUptime Health says so, and a custom probe's page under **Other Probes**.

### 其他問題

:::details 探測器啟動後立即停止
Its log names what is missing: `PROBE_KEY is not set`, `Neither ONEUPTIME_URL nor PROBE_INGEST_URL is set`, or `PROBE_ID is not set`. When all three are set but the ID and key do not match a probe, OneUptime refuses them and the probe stops at once, with OneUptime's answer in its log: `No probe has this ID and key`. Copy the ID and key again with **Show ID and Key**.

When the ID is a probe's and the key is not its key, the probe's page says so too, under its connection status: when the probe was last refused, and from which address, for 24 hours.
:::

:::details The probe started while OneUptime could not be reached
It keeps trying, and connects as soon as OneUptime answers: 30 seconds after the first failure, then twice as long after each one, up to every 5 minutes. Each failure is logged with what went wrong and when the probe tries again, starting `Failed to register probe`. Until it connects, `/status/ready` answers that it is not registered yet.
:::

:::details The probe is Disconnected after its host restarted
It was started without a restart policy, so it stayed stopped. Start it with `docker start oneuptime-probe`, then give it the policy with `docker update --restart unless-stopped oneuptime-probe`, so that it starts by itself after the next restart.
:::

:::details 探測器一直正常，直到有人重設了它的金鑰
探測器頁面上的 **重設探測器金鑰** 會產生新金鑰，舊金鑰立即失效。用 **顯示 ID 和金鑰** 複製新金鑰，把它設為 `PROBE_KEY`，然後重新啟動探測器。

Until then, the probe's page says so under its connection status: when the probe was last refused, from which address, and that the key it sends is the one it had before the reset.
:::

:::details A self-hosted global probe shows twice, and the old one stays Disconnected
A global probe is known by its key alone. Started with a new key, it registers as a new global probe of the same name, and every monitor stays on the old one, which stays **Disconnected**. This happens when the key is generated again, for example by the Helm chart under Argo CD or `helm template` without `gitops: argocd`. The server's log then names the new probe and says what to do. OneUptime never moves the monitors on its own: anyone with `REGISTER_PROBE_KEY` can register a probe of any name, so a name proves nothing. New monitors are no longer given a global probe that has been **Disconnected** for more than a day.

To get the monitors checked again, do one of these in the Admin Dashboard, under **Settings > Global Probes**:

- Give the probe its old key back. Pick **Show ID and Key** on the old row, set that key as the probe's `PROBE_KEY` (the probe's `key` in the Helm chart's values, or `GLOBAL_PROBE_1_KEY` in `config.env`), restart the probe, then delete the new row.
- Or pick **Move Monitors** on the old row and choose the new probe. Every monitor of the old probe, in every project, moves to it in one step. A monitor that already runs on both keeps both. Then delete the old row.

Pin the key so it does not change again: with the Helm chart, set the probe's `key` or `existingSecret`, or `gitops: argocd` (see the chart's [Argo CD and `helm template`](https://github.com/OneUptime/oneuptime/blob/main/HelmChart/Public/oneuptime/docs/configuration.md#argo-cd-and-helm-template)).
:::

:::details 監測器提示無法連到私有位址
在你允許之前，探測器會拒絕私有位址。在探測器上設定 `PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=true` 並重新啟動它：請參閱 [私有網路存取](/docs/self-hosted/private-network-access)。
:::

如果問題仍未解決，請在 [GitHub](https://github.com/oneuptime/oneuptime) 上建立 issue，或 [聯絡支援](https://oneuptime.com/support)。

## 後續步驟

:::cards
- [建立監測器](/docs/monitor/create-monitor): 選擇要檢查的內容，以及由哪些探測器檢查。
- [傳入請求 Ingress](/docs/probe/incoming-request-ingress): 讓無法連上網際網路的服務透過探測器傳送心跳。
- [封包擷取](/docs/probe/packet-capture): 從儀表板擷取探測器看到的流量。
- [私有網路存取](/docs/self-hosted/private-network-access): 讓探測器檢查私有位址。
:::
