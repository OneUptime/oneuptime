# カスタム プローブ

カスタムプローブは、自分のネットワーク内で実行する小さなエージェントです。追加したモニター (社内の Web サイト、API、ファイアウォールの内側のサーバーなど) をチェックし、結果を OneUptime に送ります。HTTPS で外向きの接続だけを開くため、ネットワーク内のどこにもインターネットからの接続を受け入れる必要はありません。プローブ、エージェント、コレクター、Runner のどれを使うかは、 [どれを使うべきか](/docs/introduction/which-one#プローブエージェントコレクターrunner-のどれか) を参照してください。

:::cards
- [仕組み](#仕組み): プローブが行うことと、OneUptime がプローブの稼働を知る方法。
- [プローブをインストールする](#プローブをインストールする): OneUptime で作成し、Docker、Docker Compose、Kubernetes で実行して、モニターに追加します。
- [環境変数](#環境変数): プローブが読むすべての設定とそのデフォルト値。
- [切断されたプローブを調べる](#切断されたプローブを調べる): プローブから OneUptime へのリクエストがどこで止まっているかを突き止めます。
:::

## 仕組み

```mermaid title="カスタムプローブが行うこと"
sequenceDiagram
    participant P as カスタムプローブ
    participant O as OneUptime
    P->>O: 稼働中です<br/>(毎分)
    P->>O: 自分のモニターのうち、<br/>どれが実行時期?
    O-->>P: チェックするモニター
    Note over P: ネットワーク内で<br/>それぞれをチェック
    P->>O: 結果を送信
    Note over O: ステータスを更新し、<br/>インシデントやアラートを開く
```

- **プローブは外向きに接続します。** すべてのリクエストはプローブから `ONEUPTIME_URL` へ HTTPS で送られます。ネットワークの外からプローブに届く必要のあるものはありません。
- **自分のモニターだけをチェックします。** プローブは自分が追加されているモニターを OneUptime に問い合わせ、それぞれを実行時期にチェックして結果を返します。モニターのステータスが変わるかどうかは、OneUptime が結果をもとに判断します。
- **OneUptime はプローブの稼働を見守ります。** プローブからのリクエストはどれも生存の合図として数えられ、プローブは少なくとも毎分 1 回送ります。約 3 分間何も届かないと、プローブは **切断済み** と表示され、その所有者に通知されます。所有者のいないプローブでは、プロジェクト所有者に通知されます。どの障害とも同じように通知を受け、戻るまでインシデントを 1 件にするには、[プローブステータスモニター](/docs/monitor/probe-status-monitor) を追加します。プローブのページの **このプローブを監視** で作成できます。

## 始める前に

- **OneUptime Cloud では Growth プラン。** プローブの作成に必要です。セルフホストのインストールにはプランの制限はありません。
- **プローブを作成する権限。** プロジェクト所有者、プロジェクト管理者、プロジェクトメンバーが持っており、ロールでプローブの作成が許可されている人も持っています。
- **監視したいネットワーク内のマシン。** Docker、Docker Compose、Kubernetes のいずれか、プローブがチェックするサービスへの経路、`ONEUPTIME_URL` への外向きの HTTPS が必要です。 Outbound HTTPS to the internet is optional: see [When a probe loses its internet access](#when-a-probe-loses-its-internet-access).

## プローブをインストールする

:::steps
### プローブを作成する

**モニター → 設定 → プローブ** を開き、 **プローブを作成** をクリックします。 **名前** と **説明** を入力します。どちらも必須です。 **その他の項目** には **プローブロゴ** 、すべての新しいモニターでこのプローブが最初から選択されるようにする **新しいモニターに追加** 、そして **ラベル** があります。

On a self-hosted OneUptime, a master admin can create a global probe instead, which every project can use, in the Admin Dashboard under **Settings > Global Probes**. There, **Add to new monitors**, under **More fields**, starts on: new monitors start with the probe selected, except in a project that turned off **Add global probes to new monitors** on this page. To put the probe on the monitors there are already, pick **Add to Existing Monitors** in its menu, which says how many monitors that is before it adds the probe. It adds it to every monitor a probe checks, but not in those projects, and not to a monitor made for a network device, which keeps its device's probe. A monitor someone took the probe off gets it back.

### ID とキーをコピーする

プローブの接続には ID とキーが必要です。コピーするには、 **カスタムプローブ** テーブルでプローブのメニューを開き、 **ID とキーを表示** を選びます。テーブルを見られる人は誰でもプローブの ID をコピーできますが、キーが表示されるのはプロジェクト所有者とプロジェクト管理者だけです。彼らには **ID とキーを表示** が表示され、他の人には **ID を表示** が表示されます。

プロジェクト所有者とプロジェクト管理者はプローブをクリックすることもできます。そのページの **カスタムプローブをセットアップ** カードには、ID とキーが入力済みの Docker コマンドが表示されます。

### プローブを実行する

選んだマシンで、プローブの ID とキーを使って実行します。OneUptime をセルフホストしている場合は、 `ONEUPTIME_URL` を `https://oneuptime.com` ではなく自分のインストールの URL にしてください。

各 OneUptime は、自分のリリースのインストールスクリプトを配布します。以下のコマンドは `https://oneuptime.com` からダウンロードするので、セルフホストの OneUptime ではこのアドレスを自分の URL に置き換えてください。インストールスクリプトはまず `install.sh` として保存されるので、実行する前に内容を読めます。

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

その後、 `docker compose up -d` で起動します。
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

その後、 `kubectl apply -f oneuptime-probe.yaml` で適用します。
@tab install.sh
```bash
curl -fsSL https://oneuptime.com/install/probe -o install.sh
ONEUPTIME_URL=https://oneuptime.com \
  PROBE_ID=<probe-id> \
  PROBE_KEY=<probe-key> \
  bash install.sh
```
:::

ホストネットワーク (`--network host`、 `network_mode: host`) を使うと、プローブはホスト自身のネットワークを IPv6 も含めて使えます。ホストネットワークなしで実行する前に、 [IPv6 の宛先を監視する](#ipv6-の宛先を監視する) をお読みください。

Each setup starts the probe again after it crashes and after its host restarts: Docker and Docker Compose with the `unless-stopped` restart policy, which the install script sets too, and Kubernetes with its Deployment. A probe started with an older command, without `--restart`, stays stopped after a reboot: give it the policy with `docker update --restart unless-stopped oneuptime-probe`.

Each setup starts the probe from the image of the release this OneUptime runs, `oneuptime/probe:{{PROBE_IMAGE_TAG}}`, as the install script and the command on the probe's page do, so the probe runs every check OneUptime hands it. These docs name the release of the OneUptime that serves them: on a self-hosted OneUptime, open them there, or copy the command from the probe's page.

ホストのネットワークを使わない場合 (上の Kubernetes の Deployment や、Docker のブリッジネットワーク) 、プローブのチェックはホスト自身のアドレスからマシンを出ていきますが、プローブはコンテナーの中からそのアドレスを見られません。 `PROBE_HOST_IP_ADDRESSES` でそのアドレスを伝えると、 [セキュリティイベント](/docs/telemetry/security-events) はプローブのポーリング、検出、モニターチェックをプローブ自身の作業と見分けます。Kubernetes の Deployment では、デュアルスタックのノードの両方のアドレスを持つ `status.hostIPs` から設定します。1.29 より前の Kubernetes では `status.hostIP` を使います。Docker のブリッジネットワークでは、 `-e PROBE_HOST_IP_ADDRESSES=192.168.1.20` のようにホストのアドレスを自分で指定します。

The Kubernetes Deployment also sets `enableServiceLinks: false`. Otherwise Kubernetes gives the probe a variable for every Service in its namespace, and one called `redis`, `database` or `clickhouse` gives it a value such as `REDIS_PORT=tcp://10.96.12.7:6379` under the name of a OneUptime setting: the probe ignores it and says so in its log. With its 2Gi memory limit, the probe runs one synthetic check at a time: [Synthetic Monitor](/docs/monitor/synthetic-monitor) says what more checks at once need. Kubernetes restarts the probe when `/status/live` stops answering, and counts it ready once `/status/ready` says it has connected to OneUptime.

### 接続を確認する

1、2 分以内に、 **カスタムプローブ** テーブルのプローブの **ステータス** が **接続済み** になります。 **切断済み** のままなら、理由はプローブのログに書かれています。 [切断されたプローブを調べる](#切断されたプローブを調べる) を参照してください。

### プローブにモニターをチェックさせる

プローブがチェックするのは、追加されているモニターだけです。新しいモニターは **モニターを作成** の **プローブと間隔** ステップでプローブを選びます。既存のモニターでは、モニターを開いて **構成 → プローブと間隔** に移動します。このページには 3 枚のカードがあります。

- **監視間隔** : モニターの各プローブがどのくらいの頻度でチェックするか。間隔を選ぶとすぐに保存されます。合成、Custom Code、SSL 証明書のモニターでは 5 分以上の間隔が提示されます。すでにそれより短い間隔や API で設定したスケジュールのモニターは、その設定を保ったまま一覧に表示します。
- **プローブ** : **プローブを追加** をクリックし、カスタムプローブを選びます。プローブにこのモニターのチェックをやめさせるには、行のメニューの **編集** でオフにするか、行を削除します。
- **プローブの合意** : ステータスが変わる前に、モニターのプローブのうちいくつが同じ結果を見る必要があるか。「... のプローブが一致したら、このモニターのステータスを変更する」という文に入力します。すべてのプローブにするにはボックスを空のままにします。参加するのはオンで接続中のプローブだけなので、それより大きい数もすべてを意味します。数はボックスを離れるか **Enter** を押すと保存されます。

プローブがチェックしないモニター (手動、受信リクエスト、受信メール、サーバー、ネットワークデバイス、テレメトリのモニター) には、プローブと間隔のページはありません。
:::

> [!TIP]
> `http://10.0.0.5/health` のようなプライベートアドレスをチェックするプローブには `PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=true` が必要です。許可するまで、プローブはプライベートアドレスを拒否します。 [プライベートネットワークへのアクセス](/docs/self-hosted/private-network-access) を参照してください。 ホストポートでのパッシブな Syslog やフロー収集が不要な場合は、`PROBE_SYSLOG_RECEIVER_ENABLED=false` と `PROBE_NETFLOW_RECEIVER_ENABLED=false` を設定してください（または、これらをデフォルトで無効にするサーバーの `/install/probe` スクリプトを使用してください）。

## プローブを更新する

A probe runs the release of the image it was started from. To update it, start it again with the same probe ID and key from the image of the release OneUptime runs, `oneuptime/probe:{{PROBE_IMAGE_TAG}}`. The `oneuptime/probe:release` image is always the newest release, which can be newer than a self-hosted OneUptime.

A probe of a server that follows the stable channel can run `oneuptime/probe:stable`, the newest stable release, instead: see [Release channels](/docs/installation/upgrading#release-channels).

:::tabs
@tab Docker
```bash
docker pull oneuptime/probe:{{PROBE_IMAGE_TAG}}
docker rm -f oneuptime-probe
```

その後、 [プローブを実行する](#プローブを実行する) のコマンドをもう一度実行します。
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

プローブのページの **プローブステータス** に、実行中のバージョンが表示されます。17.1.0 より古いプローブは [ワンタイムコードのシークレット](/docs/monitor/monitor-secrets#ワンタイムコードでサインインする) のコードを作れません。そのことはプローブのページに表示され、プローブがチェックするモニターのフォームにも表示されます。JSON の配列、単一の値、またはテキストである API モニターのリクエストボディを送るには古すぎるプローブも同じです。

A probe on a later release than OneUptime, such as one started from `oneuptime/probe:release` before a self-hosted OneUptime was upgraded to it, says so on its page too, with the image of OneUptime's release to start it from.

プローブが OneUptime よりメジャーリリース 1 つ以上遅れると、その所有者に 1 回だけ、足りないものとこのセクションへのリンクが通知されます。所有者のいないプローブはプロジェクト所有者に通知します。再び通知されるのは、より新しいメジャーリリースに遅れたとき、または更新後に再び遅れたときだけです。受け取り方は各自が **ユーザー設定 → 通知設定** の **プローブがメジャーリリース 1 つ分遅れている** で選びます。最初はメールです。マイナーリリースだけ遅れているプローブは、そのページにそう表示され、誰にも通知されません。

## チェックイン時にプローブが送るもの

Every request the probe sends carries its ID and key, the release it runs and what it can do, and once a minute it checks in with the addresses it knows itself by and what went wrong on it since its last check-in. Nothing else about your network is sent, beyond the results of its checks and what its warnings and errors say.

| フィールド | 送信 | OneUptime の使い方 |
| --- | --- | --- |
| `probeVersion` | すべてのリクエスト | プローブが動作しているリリースを保持します。プローブのページと **カスタムプローブ** は、OneUptime より古いときにそう表示し、メジャーリリース 1 つ分遅れたときに所有者へ 1 回通知します。 |
| `probeCapabilities` | すべてのリクエスト | プローブにできる作業だけを渡します。より新しいプローブが必要なチェックは、プローブを更新するよう伝える文とともに失敗します。 |
| `probeInterfaceAddresses` | 1 分に 1 回 | プローブのネットワークインターフェースのアドレスと、 `PROBE_HOST_IP_ADDRESSES` で渡されたアドレスを保持します。 [セキュリティイベント](/docs/telemetry/security-events) はこれらで、ネットワークフロー内のプローブ自身のポーリング、検出、モニターチェックを見分け、ブロックリストはこれらを決してブロックしません。ループバック、リンクローカル、マルチキャストのアドレスは除かれます。 |
| `recentProblems` | With a check-in, when there is something new | Keeps for 24 hours, in Valkey only, the warnings and errors the probe logged (the last 50 at most), each time it could not reach OneUptime, and the settings it printed at startup, sent once and then every hour. Keys and passwords are hidden, as in its log. Its page shows them under **Recent Problems** and **Startup Settings** to Project Owners and Project Admins. Not sent when the probe was started with `PROBE_SEND_RECENT_LOGS=false`. |

OneUptime は、プローブのチェックイン元のアドレスも OneUptime から見えるとおりに保持します。ネットワークに NAT がある場合はその NAT のアドレスです。プローブのページは、プローブを読める人に、 **プローブステータス** の下に両方を **チェックイン元アドレス** と **インターフェースのアドレス** として表示し、まだチェックインしていないプローブにはどちらも表示しません。

プローブが自分のアドレスについて言うことはプローブの申告にすぎず、キーを持つ人なら誰でもどんなアドレスでも申告できます。そのためセキュリティイベントは、アドレスだけを理由にトラフィックを脇に置くことはありません。到達した各ホストとポートも、プローブが到達するよう設定されたものである必要があり、それを超えるものはプローブの名前とともに報告されます。

## プロキシ経由で接続する

プローブが OneUptime やチェック対象のサイトに届くためにプロキシを通す必要がある場合は、プロキシのアドレスを指定します。

| 変数 | 役割 |
| --- | --- |
| `HTTPS_PROXY_URL` | OneUptime 自体やほとんどのサイトを含む、HTTPS アドレス用のプロキシ。 |
| `HTTP_PROXY_URL` | 平文の HTTP アドレス用のプロキシ。 |
| `NO_PROXY` | プローブが直接接続するホスト。カンマ区切りです。 |

プロキシのアドレスは `http://proxy.example.com:8080` と書き、ユーザー名とパスワードを求めるプロキシなら `http://username:password@proxy.example.com:8080` と書きます。ほとんどのプロキシは両方の種類のアドレスを扱うので、両方の変数に同じ URL を設定してください。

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

プロキシを通るもの:

- **プローブ自身から OneUptime へのリクエスト。**
- **モニターの HTTP チェック** : Website、API、外部ステータスページ、Custom Code、SSL 証明書、合成、ドメインのモニター。SSL 証明書と合成のモニターは `HTTPS_PROXY_URL` を使い、それだけが設定されている場合は `HTTP_PROXY_URL` を使います。
- **その他のチェックは通りません。** Ping、Port、DNS、SNMP など HTTP ではないチェックは直接接続します。

A `NO_PROXY` entry is a host name (`api.internal`), a domain with a leading dot or `*.` for every name under it (`.internal.example.com`), either of them with a `:port`, an address (`10.0.0.5`, `fd00::5`), an address range (`10.0.0.0/8`, `fd00::/8`), or `*` for everything. A range matches a monitor whose URL holds an address in it, not a host name that resolves into it: list such names too. Every monitor reads the list the same way, and the probe logs a warning at startup for each entry it cannot read, which it ignores. The lowercase names `http_proxy`, `https_proxy` and `no_proxy`, and `HTTP_PROXY` and `HTTPS_PROXY`, work too.

## IPv6 の宛先を監視する

プローブが IPv6 の宛先を監視できるのは、プローブ自身のネットワークに IPv6 がある場合だけです。

- **`--network host` 付きの Docker、または `network_mode: host` 付きの Compose** (上記の構成): プローブはホストのネットワークを共有するので、ホストに IPv6 があるときに限り IPv6 があります。
- **Docker のブリッジネットワーク** (ホストネットワークなしの場合): そのネットワークで IPv6 をオンにしない限り IPv6 はありません (下記参照)。
- **Kubernetes** : Pod に IPv6 があるのは、デュアルスタックまたは IPv6 のみのクラスターだけです。

確認するには、プローブの内側から公開 IPv6 アドレスに ping します。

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

`1 received` は、プローブが IPv6 の宛先に届くことを意味します。プローブに使える IPv6 がない場合、 `ping` はすぐに失敗し、エラーがその理由を示します。

| エラー | 意味 |
| --- | --- |
| `Network is unreachable` | プローブのネットワークに IPv6 のルートがありません。IPv6 のない Docker のブリッジネットワーク、IPv4 のみの Kubernetes クラスター、または IPv6 接続のないホストです。 |
| `Cannot assign requested address` | プローブのネットワーク名前空間で IPv6 がオフになっています。 `net.ipv6.conf.all.disable_ipv6` と `net.ipv6.conf.lo.disable_ipv6` を確認してください。プローブ内で `cat /proc/sys/net/ipv6/conf/all/disable_ipv6` を実行すると、オフのときは `1` が出力されます。ホストネットワークでは、これらはホストの設定です。 |
| `Address family not supported by protocol` | カーネルが `ipv6.disable=1` で起動されているため、マシンに IPv6 がまったくありません。カーネルのコマンドラインから外して再起動するか、別のマシンでプローブを実行してください。 |

いずれの場合も宛先には何も送られていないので、プローブには宛先が稼働しているかどうかがわかりません。チェックはそれでも失敗しますが、Ping モニターの失敗理由は、宛先が応答しなかったとは言わず、プローブ側の問題であることを示します。

```text
This probe cannot send IPv6 traffic (ping6: connect: Cannot assign requested address), so 2001:db8::1 was never contacted. The probe has no usable IPv6 address or route; this says nothing about whether 2001:db8::1 is up. Monitor IPv6 destinations from a probe that has IPv6 connectivity.
```

失敗とともに記録されるネットワークパスには `Traceroute could not run: this probe cannot send IPv6 traffic (...)` と表示されます。プローブのネットワークを直すか、IPv6 のあるプローブにモニターを移してください。

### ホストネットワークなしの IPv6

ホストネットワークを使えない場合は、IPv6 をオンにした Docker ネットワークにプローブを接続します。ホスト自体には引き続き IPv6 が必要です。

```bash
docker network create --ipv6 oneuptime-probe-ipv6
docker run --name oneuptime-probe --network oneuptime-probe-ipv6 --restart unless-stopped -e PROBE_KEY=<probe-key> -e PROBE_ID=<probe-id> -e ONEUPTIME_URL=https://oneuptime.com -d oneuptime/probe:{{PROBE_IMAGE_TAG}}
```

Docker Engine 27 以降は、ネットワーク用の IPv6 サブネットを選び、プローブの外向きの IPv6 をホストのアドレスの背後でマスカレードします。それより古いバージョンでは、明示的な IPv6 サブネット (例: `docker network create --ipv6 --subnet fd00:0:0:1::/64 oneuptime-probe-ipv6`) と、 `/etc/docker/daemon.json` の `"ip6tables": true` と `"experimental": true` が必要です。Docker Compose では、 `network_mode: host` を外し、プローブのネットワークに `enable_ipv6: true` を設定します。

## 検出スキャンでの NetBIOS 名の照会

**Windows 名を照会（NetBIOS）** をオンにした [ネットワーク検出スキャン](/docs/monitor/network-device-monitor) は、SNMP システム名のない各ホストに、プローブから NetBIOS 名の照会 (NBSTAT) を送ります。これを使うスキャンでは、次の通信を許可してください。

- **照会されるホスト:** SNMP システム名も逆引き DNS 名 (PTR) もない検出済みのホストで、プライベートアドレス (`10.0.0.0/8`、 `172.16.0.0/12`、 `192.168.0.0/16`) またはキャリアグレード NAT アドレス (`100.64.0.0/10`) のものだけです。公開アドレスは照会されず、プローブからの逆引き DNS で名前が得られたホストには照会が送られません。逆引きが失敗した、タイムアウトした、または照会の時間予算が尽きて飛ばされたホストは、PTR レコードがあっても照会されることがあります。
- **送信:** プローブの 1 つのエフェメラル (ランダムで大きな番号の) 送信元ポートから、それらのホストの UDP ポート 137 への UDP。上記のプロキシ設定は適用されません。
- **受信:** 各ホストの UDP ポート 137 からそのエフェメラルポートへの応答。ステートフルファイアウォールなら自動的に許可されます。応答がないと、ホストは IP アドレスで呼ばれたままになります。

この照会にはコンテナーの追加の capability は不要で、Kubernetes の Pod ネットワークからも動作します。1 回のスキャンで照会するのは最大 2,000 ホスト (`PROBE_DISCOVERY_NETBIOS_MAX_HOSTS` で 4,000 まで増やせます) で、応答のないホストにはもう 1 回だけ照会を送り、照会を毎秒約 100 件のペースで送り、その作業に合わせた時間制限で止まります - 2,000 ホストの完全な照会で約 54 秒、どんな場合も 2 分以内です。グローバルプローブはスキャンの設定にかかわらず NetBIOS の照会を送らないので、NetBIOS 名が必要なスキャンはカスタムプローブから実行してください。このオプションは新しいスキャンではオンです。多数のホストへの NBSTAT 照会は侵入検知のルールに引っかかることがあるため、それが問題になるネットワークのスキャンではオフにするか、事前にセキュリティチームに伝えてください。

## 環境変数

プローブは起動時に環境から設定を読みます。設定を変えたら、プローブを再起動してください。プローブが読めない数値や、変数が許す範囲外の数値は無視され、デフォルト値が使われます。パケットキャプチャの上限だけは、代わりにその範囲内に収められます。

### 必須

| 変数 | 内容 |
| --- | --- |
| `PROBE_KEY` | **ID とキーを表示** で得られるプローブのキー。これがないとプローブは起動時に停止します。 |
| `PROBE_ID` | **ID とキーを表示** で得られるプローブの ID。これがないとプローブは起動時に停止します。 |
| `ONEUPTIME_URL` | OneUptime の場所。 `https://oneuptime.com` または自分のインストールの URL です。これがないとプローブは起動時に停止します。 |

### モニターのチェック

| 変数 | デフォルト | 役割 |
| --- | --- | --- |
| `PROBE_MONITORING_WORKERS` | `10` | プローブが同時にチェックするモニターのバッチ数。 |
| `PROBE_MONITOR_FETCH_LIMIT` | `50` | 1 つのバッチに含まれるモニターの数。 |
| `PROBE_MONITOR_RETRY_LIMIT` | `3` | 失敗したモニターチェックの最初の試行の後の再試行回数。ステップが独自の回数を設定していないときに使われ、最大 4 回の試行になります。 `0` で再試行をオフにします。 |
| `PROBE_MONITOR_CHECK_TIMEOUT_IN_MS` | `900000` | 1 つのモニターをチェックする期限。過ぎるとチェックは打ち切られ、次のサイクルで再試行されます。合成スクリプトのタイムアウトを上げるとデフォルトも伸びるので、スクリプトが途中で切られることはありません。 |
| `PROBE_SYNTHETIC_MONITOR_SCRIPT_TIMEOUT_IN_MS` | `60000` | 合成モニターのスクリプトのタイムアウト (ミリ秒)。 |
| `PROBE_SYNTHETIC_MONITOR_CHROMIUM_SANDBOX_ENABLED` | `false` | `true` にすると、合成モニターの Chromium を専用のサンドボックス内で実行します。プローブのコンテナーが、Playwright のものなど、サンドボックスを許可する seccomp プロファイルで動いている場合にだけオンにしてください。そのようなプロファイルがないと Chromium は起動できません。オフの間は、プローブが起動時に警告をログに出します。 |
| `PROBE_SYNTHETIC_MONITOR_MAX_QUEUE_SIZE` | `16` | このプローブが新しい取得を止めるまでにブラウザー枠を待機できる合成モニター実行の最大数。最小値は 1。デフォルトはプローブの合成モニター同時実行数の 4 倍（最小 4）です。 |
| `PROBE_CUSTOM_CODE_MONITOR_SCRIPT_TIMEOUT_IN_MS` | `60000` | Custom Code モニターのスクリプトのタイムアウト (ミリ秒)。 |
| `PROBE_ALLOW_PRIVATE_NETWORK_MONITORS` | `false` | `true` にすると、このプローブの Website、API、外部ステータスページ、Custom Code のモニターがプライベートアドレスに届けるようになります。 [プライベートネットワークへのアクセス](/docs/self-hosted/private-network-access) を参照してください。 |
| `PROBE_CERTIFICATE_REVOCATION_CHECK_ENABLED` | `true` | このプローブの SSL 証明書、Website、API のモニターは、ブラウザーと同じように、証明書の発行者にその証明書を失効させたかどうかを問い合わせます。`false` にすると問い合わせをやめます。インターネットにアクセスできないプローブなどで使います。プローブが到達できない発行者が失効と見なされることはありません。プローブは到達できないレスポンダーごとに数秒待ちますが、それはおよそ 5 分に 1 回です。[SSL 証明書モニター](/docs/monitor/ssl-certificate-monitor) を参照してください。 |
| `PROBE_CRL_CACHE_MAX_MB` | `64` | このプローブが証明書失効リスト（CRL）を保持するメモリ（メガバイト）。最小値は 1。各 CRL は発行者の次回更新まで（最長 1 時間）保持され、その後は変更されている場合にのみ再ダウンロードされます。モニターが使う CRL が収まらない場合、プローブは一部を期限前にダウンロードし、1 時間に 1 回まで警告をログに記録します。 |
| `PROBE_NETWORK_DEVICE_POLL_CONCURRENCY` | `25` | プローブが同時にポーリングするネットワークデバイスの数。多くのデバイスをポーリングするプローブでは値を上げてください。 |
| `PROBE_MAX_CONCURRENT_TRACEROUTES` | `8` | ネットワークモニターのチェック失敗後にプローブが同時に実行するトレースルートの最大数、1 から 64 まで。 |
| `PROBE_HOLD_RESULTS_WHEN_OFFLINE` | `true` | Set to `false` to report every failed check of a public address while the probe has lost the internet access it had, instead of holding its result until the probe is back. See [When a probe loses its internet access](#when-a-probe-loses-its-internet-access). |

合成モニターが動作する上限 (同時に動く数、メモリ、ディスク) は [合成モニター](/docs/monitor/synthetic-monitor) のページにあります。

### OneUptime との通信

| 変数 | デフォルト | 役割 |
| --- | --- | --- |
| `HTTP_PROXY_URL`、 `HTTPS_PROXY_URL`、 `NO_PROXY` | なし | プロキシの設定。 [プロキシ経由で接続する](#プロキシ経由で接続する) を参照してください。 |
| `PROBE_API_REQUEST_TIMEOUT_IN_MS` | `45000` | プローブが OneUptime に送る各リクエストの期限。 |
| `PROBE_API_SLOW_REQUEST_THRESHOLD_IN_MS` | `10000` | OneUptime へのリクエストがこれより遅いと警告をログに出します。 |
| `PROBE_HOST_IP_ADDRESSES` | なし | ホストのネットワークを使わないプローブのための、カンマ区切りのホストの IP アドレス。チェックインのたびにプローブ自身のアドレスと並べて送られます。 [プローブを実行する](#プローブを実行する) を参照してください。 |
| `PROBE_INGEST_BATCH_SIZE` | `50` | プローブが1回のバッチリクエストでOneUptimeにまとめて送信するチェック結果の最大件数（1〜200）。 |
| `PROBE_INGEST_FLUSH_INTERVAL_MS` | `300` | プローブが途中バッチを送信するまでの最大待機時間（ミリ秒、0〜10000）。 |
| `PROBE_INGEST_MAX_QUEUE_SIZE` | `2000` | OneUptimeが混雑している間にプローブのメモリに保持する未送信チェック結果の最大件数（1〜50000）。 |
| `PROBE_NETWORK_DEVICE_INGEST_BATCH_SIZE` | `25` | プローブが1回のバッチリクエストでOneUptimeにまとめて送信するネットワーク機器ポーリング結果の最大件数（1〜100）。 |
| `PROBE_NETWORK_DEVICE_INGEST_FLUSH_INTERVAL_MS` | `500` | プローブがネットワーク機器ポーリング結果の途中バッチを送信するまでの最大待機時間（ミリ秒、0〜10000）。 |
| `PROBE_NETWORK_DEVICE_INGEST_MAX_QUEUE_SIZE` | `1000` | OneUptimeが混雑している間にプローブのメモリに保持する未送信ネットワーク機器ポーリング結果の最大件数（1〜20000）。 |
| `PROBE_SEND_RECENT_LOGS` | `true` | Set to `false` to send none of the warnings and errors the probe logs, the times it could not reach OneUptime, or its startup settings with its check-ins: they stay in its own log. See [What a probe sends when it checks in](#チェックイン時にプローブが送るもの). |

### ネットワーク検出

| 変数 | デフォルト | 役割 |
| --- | --- | --- |
| `PROBE_DISCOVERY_SCAN_TIMEOUT_IN_MS` | `5400000` (90 分) | 1 回のネットワーク検出スイープの期限。過ぎると打ち切られ、スキャンは失敗として報告されます。 |
| `PROBE_DISCOVERY_PROGRESS_INTERVAL_IN_MS` | `30000` | 実行中の検出スイープが、それまでに見つけたホストをアップロードする頻度。長いスキャンでも進捗が見え、完了前にデバイスをインポートできます。最小 `5000`。 |
| `PROBE_DISCOVERY_SCAN_CONCURRENCY` | `0` | 検出スイープが同時に調べるアドレスの固定数。未設定 (または `0`) にすると、スキャンの対象から算出されます。プローブのコンテナーが極端に小さいか大きい場合を除き、それが望ましい設定です。 |
| `PROBE_DISCOVERY_REVERSE_DNS_BUDGET_IN_MS` | `0` | スイープで見つかったホストの逆引き DNS 名 (PTR) を調べる時間制限 (ミリ秒)。下記を参照してください。 |
| `PROBE_DISCOVERY_NETBIOS_MAX_HOSTS` | `0` | 1 回のスキャンの NetBIOS 照会が問い合わせてよいホスト数。下記を参照してください。 |
| `PROBE_DISCOVERY_MAX_CONCURRENT_SCANS` | `4` | このプローブで同時に実行される独立した検出スキャンの最大数。1 から 16 までです。下記を参照してください。 |

`PROBE_DISCOVERY_REVERSE_DNS_BUDGET_IN_MS` : 未設定 (または `0`) にすると、制限はホスト数から算出されます。約 860 ホストまでは 60 秒で、そこから増えて最大 10 分です。1000 から 1200000 まで設定できます。時間内に照会が届かなかったホストには逆引き DNS 名が付かず (SNMP や NetBIOS が名前を付けない限り IP アドレスで表示されます)、スキャンのステータスメッセージに取りこぼした数が示されます。タイムアウトまたは失敗した照会は、制限が続く間に 1 回だけ再試行され、プローブのネームサーバーに順番に問い合わせます。遅い DNS サーバーの背後にある大規模なネットワークでは値を上げてください。

`PROBE_DISCOVERY_NETBIOS_MAX_HOSTS` : NetBIOS 名をオンにしたスキャンでは、SNMP システム名のないすべてのホストに照会し、逆引き DNS 名のないホストを先に照会します。未設定 (または `0`) にすると組み込みの上限 2,000 のままです。1 から 4000 まで設定できます。上限を超えたホストには照会されず、スキャンのステータスメッセージにその数が示されます。値を上げると照会にかかる時間も伸び (時間制限はこの値から算出され、4,000 ホストで約 104 秒)、ネットワークに流れる NBSTAT データグラムも増え、侵入検知のルールに注目されます。

`PROBE_DISCOVERY_MAX_CONCURRENT_SCANS` : 余裕がある間、プローブは毎分ほかの保留中のスキャンを確認するので、長いスキャンが他のすべてのスキャンをふさぐことはありません。すべての枠が使われているときは、追加のスキャンは枠が空くまで保留されます。スキャンごとに独自のホスト並列度があるため、リソースの使用量は両方の設定に応じて増えます。小さなコンテナーではどちらかの上限を下げてください。1 にするとスキャンを 1 つずつ順番に実行します。

並列検出を使うためにカスタムプローブを更新する前に、OneUptime サーバーを更新してください。サーバーは、プローブがまだ実行中のスキャンを除外できる必要があり、それによって実行中のスキャンを編集しても新しい構成が安全にキューに入ります。更新したプローブを古いサーバーにつなぐ場合は、サーバーを更新するまで `PROBE_DISCOVERY_MAX_CONCURRENT_SCANS=1` を設定してください。

### パケットキャプチャ

| 変数 | デフォルト | 役割 |
| --- | --- | --- |
| `PROBE_PACKET_CAPTURE_ENABLED` | オフ | `true` にすると、権限を持つ人がダッシュボードからこのプローブでパケットキャプチャを開始できます。キャプチャにはホストネットワークと `NET_RAW` capability も必要です。 [パケットキャプチャ](/docs/probe/packet-capture) を参照してください。 |
| `PROBE_PACKET_CAPTURE_MAX_DURATION_IN_SECONDS` | `1800` | このプローブが実行する最長のパケットキャプチャ。5 から 1800 までです。 |
| `PROBE_PACKET_CAPTURE_MAX_FILE_SIZE_IN_MB` | `25` | このプローブが作る最大のキャプチャファイル。1 から 25 までです。 |

### プローブが待ち受けるもの

リスナーをオンにするか、デフォルトでオンのリスナーをそのままにしない限り、プローブは外向きの接続しか行いません。

| リスナー | 設定 | デフォルト | 詳細 |
| --- | --- | --- | --- |
| 受信リクエストとハートビート | `PROBE_INGRESS_PORT` | オフ | [受信リクエスト Ingress](/docs/probe/incoming-request-ingress) |
| SNMP トラップ | `PROBE_SNMP_TRAP_RECEIVER_ENABLED` | オン、UDP 162 | [ネットワークデバイス モニター](/docs/monitor/network-device-monitor) |
| Syslog | `PROBE_SYSLOG_RECEIVER_ENABLED` | オン、UDP と TCP 5140 | [ネットワークイベント](/docs/monitor/network-events) |
| NetFlow、IPFIX、sFlow | `PROBE_NETFLOW_RECEIVER_ENABLED` | オン、UDP 2055、4739、6343 | [ネットワークトラフィック](/docs/monitor/network-traffic) |
| ヘルスチェック | `PORT` | オン、TCP 3874 | `/status/live` と `/status/ready` |

コンテナー内では、ホストネットワークを使うか公開しない限り、ポートに他のマシンから届くことはありません。

Syslog レシーバーが転送するメッセージは 1 分あたり最大 `PROBE_SYSLOG_RATE_LIMIT_PER_MINUTE` 件 (既定値は `600`) です。それを超えても、ネットワークイベントとして読み取ったメッセージはさらに同じ数まで転送し、残りは破棄して、破棄した件数をログに出します。

`PROBE_NAME` と `PROBE_DESCRIPTION` を読むのは、 `REGISTER_PROBE_KEY` で自分自身を登録するプローブ (セルフホストのインストールがすべてのプロジェクト向けに実行するプローブなど) だけです。カスタムプローブは、名前と説明をダッシュボードから受け取ります。

## トラブルシューティング

### 切断されたプローブを調べる

プローブから OneUptime へのリクエストが成功しなくなると、プローブは `Disconnected` とされます。失敗した各リクエストがどこで止まったかはプローブのログに書かれているので、推測する必要はほとんどありません。

Once the probe reaches OneUptime again, you can read the same on its page, without a shell on its host. **Recent Problems** says from when to when it could not reach OneUptime, how many requests failed, where they stalled and how its connectivity self-test went, and lists the warnings and errors it logged. **Startup Settings** shows the environment block it printed at startup. Both are shown to Project Owners and Project Admins, for 24 hours; a global probe's are under **OneUptime Health > Global Probes** in the Admin Dashboard. While the probe cannot reach OneUptime it can send nothing, so read its log.

:::steps
#### 起動時に出力される環境ブロックを読む

Every probe prints one JSON block at boot with the OneUptime URL it is using, its request deadline, its proxy settings, the DNS resolvers it inherited, the Node/OS version, and whether TLS verification has been disabled. Its page shows it under **Startup Settings**. Include this block whenever you report a problem.

#### 失敗レポートを見つける

OneUptime へのリクエストが失敗するたびに、 `stalledAt` と `whatThisMeans` を含むブロックがログに出ます。 `stalledAt` は、リクエストが通過できなかった段階です。

| `stalledAt` | 意味 |
| --- | --- |
| `SocketAssignment` | マシンから何も出ていません。ソケットプールが飽和していたか、設定したプロキシが CONNECT トンネルを確立しませんでした。 |
| `TcpConnect` | マシンは SYN を送りましたが、何も返ってきませんでした。ファイアウォールやセキュリティ機器がパケットを捨てているか、ホストに到達できません。 |
| `TlsHandshake` | TCP は接続しましたが、TLS が完了しませんでした。多くの場合、TLS を検査する中間装置です。 |
| `RequestSend` | 接続はしましたが、リクエストが最後まで書き込まれませんでした。相手側が読み取りを止めています。 |
| `WaitingForServerResponse` | リクエストは届きましたが、サーバーから何も返ってきませんでした。 **プローブのネットワークは正常です** 。OneUptime サーバー、そのロードバランサー、リバースプロキシを確認してください。 |
| `ResponseBody` | サーバーは応答を始めましたが、途中で止まりました。 |
| `Unknown` | プローブはリクエストがどこで止まったかを判別できませんでした。次は下の接続の自己テストを読んでください。 |

同じブロックには `deadlineOverrunInMs` も含まれます。45000ms の期限が実時間で 45000ms を大きく超えていた場合は、プローブのプロセス自体がブロックされていました。ネットワークを調べる前に、ブロック内の `probeProcess.eventLoopMaxDriftInMs` を確認してください。

#### 接続の自己テストを読む

3 回続けて失敗すると、プローブは同じサーバーを 1 層ずつ (DNS、TCP、TLS、そして実際の HTTP の往復の順に) テストし、各段階を所要時間とともにログに出します。最初に失敗した段階が答えです。プロキシを設定している場合、プローブはプロキシまでの区間をテストします。実際にプローブが通るのはその区間だけだからです。このテストは最大で 5 分に 1 回実行されます。

#### 失敗になる前に遅いリクエストに気づく

成功しても `PROBE_API_SLOW_REQUEST_THRESHOLD_IN_MS` より時間がかかったリクエストは、経過時間とともにログに出ます。20 秒のリクエストをログに出し始めたプローブは、45 秒の期限を超えつつあります。
:::

OneUptime サーバー側でも、応答の遅かったプローブのリクエストや、応答が送られる前にプローブがあきらめたリクエストが、プローブの id とともにログに記録されます。この 2 つのログを合わせれば、接続のどちら側に問題があるかがわかります。

### プローブが遅れている

プローブのモニターがチェック時刻を 1 分以上過ぎても待っていて、設定より少ない頻度でしかチェックされていないとき、プローブは **遅延中** です。そのとき **カスタムプローブ** テーブルのプローブの **ステータス** には、どれだけ遅れているかが、たとえば 15 分のように表示されます。これは、最も長く待っているモニターがチェック時刻を過ぎてから待った時間です。プローブのページの **モニターのチェック** にも、同じ内容といつからかが表示されます。セルフホストの OneUptime が自分で動かすプローブについては、管理者ダッシュボードの OneUptime のヘルスにも、どれだけ遅れているか、いつからかとともに表示されます。 プローブがポーリングするネットワークデバイスも同じです。デバイスがポーリング時刻を 1 分以上過ぎても待っていると、プローブの **ステータス** も **遅延中** になり、プローブのページに **ネットワークデバイスのポーリング** がどれだけ遅れているか、いつからかとともに表示されます。そのとき順番を待っているデバイスは、オフラインになるのではなくモニターのステータスを保ち、プローブの所有者には 1 回だけ通知されます。[ネットワークデバイス モニター](/docs/monitor/network-device-monitor#1-台ずつ) を参照してください。グローバルプローブが遅延するとマスター管理者に知らされ、[プローブステータスモニター](/docs/monitor/probe-status-monitor) は自分のプローブが遅延したときにアラートを出せます。

OneUptime がプローブに作業を渡していないために、プローブが遅れることもあります。OneUptime の App レプリカがプローブからの作業の要求のほとんどにビジー状態で応答し、すべてのプローブが同時に遅れます。このときプローブのページには、プローブ側で変えることの代わりに、そのことといつからかが表示されます。プローブ側で変更する必要はなく、OneUptime が再び作業を配るとすぐに遅れを取り戻します。セルフホストの OneUptime では、管理者ダッシュボードの OneUptime のヘルスがそれらの App レプリカの名前を挙げ、まず再起動することから、何をすべきかを伝えます。マスター管理者には [停止の通知](/docs/emails/email-providers#メールやプローブが止まったときに知らせを受ける) で知らされ、それぞれのレプリカはログに `Probe alarm:` の行を書きます。

プローブは一度に最大 `PROBE_MONITORING_WORKERS` × `PROBE_MONITOR_FETCH_LIMIT` 件 (既定では 10 件) のモニターをチェックし、空きができるとすぐに次のモニターを求めます。プローブは毎分同じ時点でモニターを求め、時刻が来たものを片付けるのが次の 1 分にかかったときは、それ以降は 1 分のうちのより早い時点で求めるため、モニターは引き続き毎分チェックされます。チェックできる数より多くのモニターの時刻が来たとき、たとえば多くのチェックがタイムアウトまでかかるときに遅れます。遅れを取り戻すには:

- プローブを更新します。古いプローブは 1 分に 1 回しかモニターを求めないため、1 分に最大 `PROBE_MONITORING_WORKERS` × `PROBE_MONITOR_FETCH_LIMIT` 件しかチェックしません。
- 一度にチェックするモニターを増やします。`PROBE_MONITORING_WORKERS` を引き上げてから、プローブを再起動します。セルフホストの OneUptime が動かすプローブでは、Docker Compose なら `config.env` の `GLOBAL_PROBE_1_MONITORING_WORKERS`（`GLOBAL_PROBE_2_NAME` で名前を付けたプローブでは `GLOBAL_PROBE_2_MONITORING_WORKERS`）、Helm チャートなら値のプローブの `monitoringWorkers` です。
- CPU とメモリを増やすか、同じ `PROBE_ID` と `PROBE_KEY` でプローブをもう 1 つ動かします。コピー同士でモニターを分け合います。

プローブは一度に最大 `PROBE_NETWORK_DEVICE_POLL_CONCURRENCY` 台 (既定では 25 台) のネットワークデバイスをポーリングし、空きができるとすぐに次のデバイスを求めます。ポーリングできる数より多くのデバイスの時刻が来たとき、たとえば多くのデバイスが応答せず、ポーリングがタイムアウトまでかかるときに遅れます。遅れを取り戻すには:

- プローブを更新します。古いプローブは 1 分に 1 回しかデバイスを求めないため、1 分あたり最大 `NETWORK_DEVICE_POLL_FETCH_LIMIT` 台 (既定では 250 台) しかポーリングしません。
- 一度にポーリングするデバイスを増やします。`PROBE_NETWORK_DEVICE_POLL_CONCURRENCY` を引き上げてから、プローブを再起動します。セルフホストの OneUptime が動かすプローブでは、Docker Compose なら `config.env` の `GLOBAL_PROBE_1_NETWORK_DEVICE_POLL_CONCURRENCY`（`GLOBAL_PROBE_2_NAME` で名前を付けたプローブでは `GLOBAL_PROBE_2_NETWORK_DEVICE_POLL_CONCURRENCY`）、Helm チャートならプローブの値の `networkDevicePollConcurrency` です。
- CPU とメモリを増やすか、同じ `PROBE_ID` と `PROBE_KEY` でプローブをもう 1 つ動かします。コピー同士でデバイスを分け合います。
- デバイスの一部を別のプローブに移します。

デバイスのポーリングが遅れている間、プローブのページには、1 分あたりにポーリングしているデバイス数、各デバイスを設定どおりの頻度でポーリングするのに必要な数、遅れずにポーリングするために `PROBE_NETWORK_DEVICE_POLL_CONCURRENCY` をいくつに設定し、コピーをいくつ動かせばよいかが表示されます。オーナーに届く通知にも同じ内容が書かれています。セルフホストの OneUptime が自分で動かすプローブについては、管理者ダッシュボードの OneUptime のヘルスに、何を設定すればよいかが表示されます。

### When a probe loses its internet access

A probe that reaches the internet checks that it still does when it starts and every ten minutes: it asks google.com, facebook.com, microsoft.com, youtube.com and apple.com over HTTPS, through its proxy settings. When it reached one of them and now reaches none, it has lost its way out (a firewall or proxy change, a DNS resolver failing on its host, a NAT gateway outage), and every check of a public address fails with it. The probe then:

- logs one line saying so, and reports when and why with its check-ins: OneUptime Health in the Admin Dashboard names it, and a custom probe's page says so under **Internet Access**;
- holds the results of its failed checks of public addresses until it reaches the sites again, as OneUptime Cloud's probes do, so their monitors keep their status instead of all going down at once. A failed check asks the sites again, so holding starts with the first one. Checks of private addresses (RFC 1918, CGNAT and IPv6 unique-local addresses, single-label names, names ending in `.local` or `.internal`, and names that resolve to such addresses) are still reported, and so is every Test Monitor run.

Set `PROBE_HOLD_RESULTS_WHEN_OFFLINE=false` to report every failed check as it is. A probe that has not reached any of these sites since it started, such as one in an air-gapped network, never holds a result: it reports every check as it always did.

When more than one probe checks the same monitors, OneUptime also names a probe that fails what the others pass: more than 80% of its checks of at least 10 monitors that another probe saw up in the last 10 minutes. OneUptime Health says so, and a custom probe's page under **Other Probes**.

### その他の問題

:::details プローブが起動直後に停止する
Its log names what is missing: `PROBE_KEY is not set`, `Neither ONEUPTIME_URL nor PROBE_INGEST_URL is set`, or `PROBE_ID is not set`. When all three are set but the ID and key do not match a probe, OneUptime refuses them and the probe stops at once, with OneUptime's answer in its log: `No probe has this ID and key`. Copy the ID and key again with **Show ID and Key**.

When the ID is a probe's and the key is not its key, the probe's page says so too, under its connection status: when the probe was last refused, and from which address, for 24 hours.
:::

:::details The probe started while OneUptime could not be reached
It keeps trying, and connects as soon as OneUptime answers: 30 seconds after the first failure, then twice as long after each one, up to every 5 minutes. Each failure is logged with what went wrong and when the probe tries again, starting `Failed to register probe`. Until it connects, `/status/ready` answers that it is not registered yet.
:::

:::details The probe is Disconnected after its host restarted
It was started without a restart policy, so it stayed stopped. Start it with `docker start oneuptime-probe`, then give it the policy with `docker update --restart unless-stopped oneuptime-probe`, so that it starts by itself after the next restart.
:::

:::details 誰かがキーをリセットするまでプローブは動いていた
プローブのページの **プローブキーをリセット** は新しいキーを作り、古いキーはすぐに使えなくなります。 **ID とキーを表示** で新しいキーをコピーし、 `PROBE_KEY` に設定して、プローブを再起動してください。

Until then, the probe's page says so under its connection status: when the probe was last refused, from which address, and that the key it sends is the one it had before the reset.
:::

:::details A self-hosted global probe shows twice, and the old one stays Disconnected
A global probe is known by its key alone. Started with a new key, it registers as a new global probe of the same name, and every monitor stays on the old one, which stays **Disconnected**. This happens when the key is generated again, for example by the Helm chart under Argo CD or `helm template` without `gitops: argocd`. The server's log then names the new probe and says what to do. OneUptime never moves the monitors on its own: anyone with `REGISTER_PROBE_KEY` can register a probe of any name, so a name proves nothing. New monitors are no longer given a global probe that has been **Disconnected** for more than a day.

To get the monitors checked again, do one of these in the Admin Dashboard, under **Settings > Global Probes**:

- Give the probe its old key back. Pick **Show ID and Key** on the old row, set that key as the probe's `PROBE_KEY` (the probe's `key` in the Helm chart's values, or `GLOBAL_PROBE_1_KEY` in `config.env`), restart the probe, then delete the new row.
- Or pick **Move Monitors** on the old row and choose the new probe. Every monitor of the old probe, in every project, moves to it in one step. A monitor that already runs on both keeps both. Then delete the old row.

Pin the key so it does not change again: with the Helm chart, set the probe's `key` or `existingSecret`, or `gitops: argocd` (see the chart's [Argo CD and `helm template`](https://github.com/OneUptime/oneuptime/blob/main/HelmChart/Public/oneuptime/docs/configuration.md#argo-cd-and-helm-template)).
:::

:::details モニターがプライベートアドレスに届かないと言う
許可するまで、プローブはプライベートアドレスを拒否します。プローブに `PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=true` を設定して再起動してください。 [プライベートネットワークへのアクセス](/docs/self-hosted/private-network-access) を参照してください。
:::

それでも解決しない場合は、 [GitHub](https://github.com/oneuptime/oneuptime) で issue を作成するか、 [サポートに連絡](https://oneuptime.com/support) してください。

## 次のステップ

:::cards
- [モニターの作成](/docs/monitor/create-monitor): 何をチェックし、どのプローブでチェックするかを選びます。
- [受信リクエスト Ingress](/docs/probe/incoming-request-ingress): インターネットにアクセスできないサービスが、プローブ経由でハートビートを送れるようにします。
- [パケットキャプチャ](/docs/probe/packet-capture): プローブが見ているトラフィックをダッシュボードからキャプチャします。
- [プライベートネットワークへのアクセス](/docs/self-hosted/private-network-access): プローブにプライベートアドレスをチェックさせます。
:::
