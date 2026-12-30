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
- **監視したいネットワーク内のマシン。** Docker、Docker Compose、Kubernetes のいずれか、プローブがチェックするサービスへの経路、`ONEUPTIME_URL` への外向きの HTTPS が必要です。インターネットへの外向きの HTTPS は任意です。 [プローブがインターネットに接続できなくなったとき](#プローブがインターネットに接続できなくなったとき) を参照してください。

## プローブをインストールする

:::steps
### プローブを作成する

**モニター → 設定 → プローブ** を開き、 **プローブを作成** をクリックします。 **名前** と **説明** を入力します。どちらも必須です。 **その他の項目** には **プローブロゴ** 、すべての新しいモニターでこのプローブが最初から選択されるようにする **新しいモニターに追加** 、そして **ラベル** があります。

セルフホストの OneUptime では、代わりにマスター管理者が、すべてのプロジェクトで使えるグローバルプローブを、管理者ダッシュボードの **設定 > グローバルプローブ** で作成できます。そこでは、 **その他の項目** にある **新しいモニターに追加** が最初からオンになっています: このページで **新しいモニターにグローバルプローブを追加** をオフにしたプロジェクトを除き、新しいモニターはこのプローブが選択された状態で始まります。既存のモニターにプローブを加えるには、プローブのメニューで **既存のモニターに追加** を選びます。プローブを加える前に、対象となるモニターの数が表示されます。プローブがチェックするすべてのモニターに加えますが、それらのプロジェクトのモニターと、ネットワークデバイス用に作られたモニター (デバイスのプローブを使い続けます) には加えません。誰かがプローブを外したモニターにも、もう一度加わります。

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
Deployment がプローブのキーを持たないよう、先にキーを Secret に入れます。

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

どの構成でも、プローブはクラッシュした後やホストが再起動した後にもう一度起動します。Docker と Docker Compose では、インストールスクリプトも設定する `unless-stopped` 再起動ポリシーによって、Kubernetes では Deployment によって起動します。`--restart` のない古いコマンドで起動したプローブは、再起動後も停止したままです。 `docker update --restart unless-stopped oneuptime-probe` でポリシーを付けてください。

どの構成でも、インストールスクリプトやプローブのページのコマンドと同じく、この OneUptime が動かしているリリースのイメージ `oneuptime/probe:{{PROBE_IMAGE_TAG}}` からプローブを起動するため、プローブは OneUptime が渡すすべてのチェックを実行します。このドキュメントには、それを配信している OneUptime のリリースが書かれています。セルフホストの OneUptime では、そこでこのドキュメントを開くか、プローブのページからコマンドをコピーしてください。

ホストのネットワークを使わない場合 (上の Kubernetes の Deployment や、Docker のブリッジネットワーク) 、プローブのチェックはホスト自身のアドレスからマシンを出ていきますが、プローブはコンテナーの中からそのアドレスを見られません。 `PROBE_HOST_IP_ADDRESSES` でそのアドレスを伝えると、 [セキュリティイベント](/docs/telemetry/security-events) はプローブのポーリング、検出、モニターチェックをプローブ自身の作業と見分けます。Kubernetes の Deployment では、デュアルスタックのノードの両方のアドレスを持つ `status.hostIPs` から設定します。1.29 より前の Kubernetes では `status.hostIP` を使います。Docker のブリッジネットワークでは、 `-e PROBE_HOST_IP_ADDRESSES=192.168.1.20` のようにホストのアドレスを自分で指定します。

Kubernetes の Deployment では `enableServiceLinks: false` も設定します。設定しないと、Kubernetes は namespace 内のすべての Service について変数をプローブに渡し、`redis`、`database`、`clickhouse` という名前の Service があると、`REDIS_PORT=tcp://10.96.12.7:6379` のような値が OneUptime の設定の名前で渡されます。プローブはそれを無視し、ログにそう記録します。Kubernetes は、`/status/live` が応答しなくなるとプローブを再起動し、`/status/ready` が OneUptime に接続したと答えた時点で準備完了と見なします。

この方法では、合成モニター以外のすべての種類のモニターが動きます。合成モニターには、プローブの隣で動く `browser-runner` が必要です。インストールスクリプトはこれも起動します。[合成モニターを実行する](#合成モニターを実行する) を参照してください。

### 接続を確認する

1、2 分以内に、 **カスタムプローブ** テーブルのプローブの **ステータス** が **接続済み** になります。 **切断済み** のままなら、理由はプローブのログに書かれています。 [切断されたプローブを調べる](#切断されたプローブを調べる) を参照してください。

### プローブにモニターをチェックさせる

プローブがチェックするのは、追加されているモニターだけです。新しいモニターは **モニターを作成** の **プローブと間隔** ステップでプローブを選びます。既存のモニターでは、モニターを開いて **構成 → プローブと間隔** に移動します。このページには 3 枚のカードがあります。

- **監視間隔** : モニターの各プローブがどのくらいの頻度でチェックするか。間隔を選ぶとすぐに保存されます。合成、Custom Code、SSL 証明書のモニターでは 5 分以上の間隔が提示されます。すでにそれより短い間隔や API で設定したスケジュールのモニターは、その設定を保ったまま一覧に表示します。
- **プローブ** : **プローブを追加** をクリックし、カスタムプローブを選びます。プローブにこのモニターのチェックをやめさせるには、行のメニューの **編集** でオフにするか、行を削除します。
- **プローブの合意** : ステータスが変わる前に、モニターのプローブのうちいくつが同じ結果を見る必要があるか。「... のプローブが一致したら、このモニターのステータスを変更する」という文に入力します。すべてのプローブにするにはボックスを空のままにします。参加するのはオンで接続中のプローブだけなので、それより大きい数もすべてを意味します。このモニターを 15 分以上チェックできていないプローブ（合成モニターに対するブラウザーのないプローブなど）は、このモニターを再びチェックするまで参加しません。数はボックスを離れるか **Enter** を押すと保存されます。

プローブがチェックしないモニター (手動、受信リクエスト、受信メール、サーバー、ネットワークデバイス、テレメトリのモニター) には、プローブと間隔のページはありません。
:::

> [!TIP]
> `http://10.0.0.5/health` のようなプライベートアドレスをチェックするプローブには `PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=true` が必要です。許可するまで、プローブはプライベートアドレスを拒否します。 [プライベートネットワークへのアクセス](/docs/self-hosted/private-network-access) を参照してください。 ホストポートでのパッシブな Syslog やフロー収集が不要な場合は、`PROBE_SYSLOG_RECEIVER_ENABLED=false` と `PROBE_NETFLOW_RECEIVER_ENABLED=false` を設定してください（または、これらをデフォルトで無効にするサーバーの `/install/probe` スクリプトを使用してください）。

## 合成モニターを実行する

プローブは自分のブラウザーを持ちません。[合成モニター](/docs/monitor/synthetic-monitor) は、プローブの隣にある 2 つ目のコンテナー `browser-runner`（`oneuptime/browser-runner`）で動きます。その中に Chromium と Firefox が入っています。これがなくても、プローブはほかのすべての種類のモニターをチェックしますが、ほかのどのプローブもチェックしない合成モニターはまったくチェックされません。そのモニターのページにそう表示され、所有者には一度だけ知らされます。インストールスクリプトは、プローブの隣に `browser-runner` を起動します。ほかの方法では、プローブを次のように構成します。

:::tabs
@tab Docker
`browser-runner` を起動します。

```bash
docker run --name oneuptime-browser-runner --network host --restart unless-stopped \
  --user 65532:65532 \
  -v oneuptime-browser-runner-key:/run/oneuptime-browser-runner \
  -d oneuptime/browser-runner:{{PROBE_IMAGE_TAG}}
```

次に `docker rm -f oneuptime-probe` でプローブを削除し、3 行を加えてもう一度実行します。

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

次に `docker compose up -d` で両方を起動します。
@tab Kubernetes
`oneuptime-probe.yaml` で、プローブの Pod に `browser-runner` を、プローブ自身のコンテナーに次の行を追加します。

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

その後 `kubectl apply -f oneuptime-probe.yaml` で適用します。メモリの上限が 2Gi の `browser-runner` は、合成チェックを一度に 1 つ実行します。同時にもっと多く実行するのに必要なものは、[合成モニター](/docs/monitor/synthetic-monitor#上限) を参照してください。
@tab install.sh
インストールスクリプトは両方を起動します。OneUptime 18.8 より前にインストールしたプローブでは、同じ ID とキーで `install.sh` をもう一度実行してください。`browser-runner` が追加され、プローブの `.env` の設定はそのまま残ります。
:::

`browser-runner` は `127.0.0.1` だけで待ち受け、起動するたびに共有フォルダーへ書き込むキーが付いたチェックだけを受け付けるので、プローブ以外からは使われません。プローブがキーを読めるように、プローブと同じユーザー `65532` で動きます。

OneUptime 自体を動かしているサーバーのように、ほかのプログラムがポート 4100 を使っている場合は、`browser-runner` の `PORT` を空いているポートに設定し、同じポートを `PROBE_BROWSER_RUNNER_URL` に指定します。インストールスクリプトは `PROBE_BROWSER_RUNNER_PORT` を受け取ります。プローブが [プロキシ経由](#プロキシ経由で接続する) の場合は、同じ `HTTP_PROXY_URL`、`HTTPS_PROXY_URL`、`NO_PROXY` を `browser-runner` にも渡します。そのブラウザーもプロキシを経由します。

:::details Docker Compose で 2 つ目のグローバルプローブを使う
Docker Compose が起動する `browser-runner` は、`probe-1` 用の 1 つだけです。`docker-compose.base.yml` の `probe-2` も動かす場合は、`docker-compose.override.yml` で専用のものを用意してから、`npm start` を実行します。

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

## プローブが ping するために必要なもの

プローブのイメージは root ではなく、ユーザー `65532` で実行されます。Docker と、ほとんどのコンテナランタイムを使う Kubernetes は、コンテナに `NET_RAW` ケーパビリティを付与し、イメージはそれを `ping`、ネットワークの検出、パケットキャプチャに渡します。上のコマンドのいずれかで起動したプローブには、ほかに何も必要ありません。

ping できないプローブは、そのページの **セルフチェック** に理由とともにそのことを表示します。次のいずれかが必要です。

- **`NET_RAW` ケーパビリティ。** Docker では `--cap-add NET_RAW`、Docker Compose では `cap_add`、Kubernetes では `securityContext.capabilities.add` で追加します。26 より前の Docker では `no-new-privileges` を外してください。これがあると、root 以外のユーザーはケーパビリティを使えません。
- **そのユーザーを含む `net.ipv4.ping_group_range`。** ホストネットワークではホストの値が使われます: `sudo sysctl -w net.ipv4.ping_group_range="0 2147483647"`。Kubernetes では、プローブのポッドの `securityContext.sysctls` で設定します。Ping モニターと IP モニター、検出にはこれで十分ですが、パケットキャプチャには足りません。

SNMP トラップの UDP 162 のような 1024 未満のポートで受信するには、同じように `NET_BIND_SERVICE` ケーパビリティか、そのポート以下の `net.ipv4.ip_unprivileged_port_start` が必要です。

## プローブを更新する

プローブは、起動したイメージのリリースを実行します。更新するには、同じプローブ ID とキーで、OneUptime が動かしているリリースのイメージ `oneuptime/probe:{{PROBE_IMAGE_TAG}}` からもう一度起動します。`oneuptime/probe:release` イメージは常に最新のリリースで、セルフホストの OneUptime より新しいことがあります。

stable チャネルに従うサーバーのプローブは、代わりに最新の stable リリースである `oneuptime/probe:stable` を実行できます: [リリースチャネル](/docs/installation/upgrading#リリースチャネル) を参照してください。

プローブの隣で動く [`browser-runner`](#合成モニターを実行する) は、同じリリースのものです。`oneuptime/browser-runner` をプローブと一緒に、同じ方法で更新してください。`update.sh` は両方を更新します。

:::tabs
@tab Docker
```bash
docker pull oneuptime/probe:{{PROBE_IMAGE_TAG}}
docker rm -f oneuptime-probe
```

その後、 [プローブを実行する](#プローブを実行する) のコマンドをもう一度実行します。
@tab Docker Compose

`docker-compose.yml` でプローブの `image` を `oneuptime/probe:{{PROBE_IMAGE_TAG}}` に設定してから、次を実行します。

```bash
docker compose pull oneuptime-probe
docker compose up -d oneuptime-probe
```
@tab Kubernetes
```bash
kubectl set image deployment/oneuptime-probe oneuptime-probe=oneuptime/probe:{{PROBE_IMAGE_TAG}}
```

ファイルをもう一度適用しても同じイメージになるよう、`oneuptime-probe.yaml` にも同じイメージを書きます。
@tab install.sh
```bash
./oneuptime-probe/update.sh
```

`update.sh` はプローブのフォルダーにあります。`ONEUPTIME_PROBE_DIR` を設定しない限り `./oneuptime-probe` です。OneUptime にどのリリースを動かしているかを問い合わせ、そのリリースのイメージからプローブを起動し、そのリリースをプローブの `.env` に書き込みます。OneUptime に接続できないときは何も変更せず、そう表示します。インストールスクリプトが `update.sh` を書き込むようになる前にインストールしたプローブでは、同じ ID とキーで `install.sh` をもう一度実行してください。

誰も `update.sh` を実行しなくてもプローブを OneUptime のリリースに合わせておくには、`install.sh` を実行するときに `ONEUPTIME_PROBE_DAILY_UPDATE=true` を設定します。実行したユーザーの crontab に、`update.sh` を一日一回実行する設定が追加されます。
:::

プローブのページの **プローブステータス** に、実行中のバージョンが表示されます。17.1.0 より古いプローブは [ワンタイムコードのシークレット](/docs/monitor/monitor-secrets#ワンタイムコードでサインインする) のコードを作れません。そのことはプローブのページに表示され、プローブがチェックするモニターのフォームにも表示されます。JSON の配列、単一の値、またはテキストである API モニターのリクエストボディを送るには古すぎるプローブや、ポートモニターが必須にしている [LDAP の応答](/docs/monitor/port-monitor#ディレクトリサーバー) を求めるには古すぎるプローブも同じです。

セルフホストの OneUptime をアップグレードする前に `oneuptime/probe:release` から起動したプローブのように、OneUptime より新しいリリースのプローブも、そのページにそう表示され、起動に使う OneUptime のリリースのイメージが示されます。

プローブが OneUptime よりメジャーリリース 1 つ以上遅れると、その所有者に 1 回だけ、足りないものとこのセクションへのリンクが通知されます。所有者のいないプローブはプロジェクト所有者に通知します。再び通知されるのは、より新しいメジャーリリースに遅れたとき、または更新後に再び遅れたときだけです。受け取り方は各自が **ユーザー設定 → 通知設定** の **プローブがメジャーリリース 1 つ分遅れている** で選びます。最初はメールです。マイナーリリースだけ遅れているプローブは、そのページにそう表示され、誰にも通知されません。

## チェックイン時にプローブが送るもの

プローブが送るすべてのリクエストには、プローブの ID とキー、動かしているリリース、できることが含まれます。また毎分、自身が認識しているアドレスと、前回のチェックイン以降に起きた問題を添えてチェックインします。チェックの結果と、警告やエラーの内容のほかに、ネットワークについての情報は送られません。

各リクエストは `User-Agent` ヘッダーで、`OneUptime-Probe/19.0.0` のようにプローブとそのリリースも名乗ります。セルフホストの OneUptime の手前にあるファイアウォールは、この名前でプローブを通せます。[プローブ、エージェント、CLI にファイアウォールを通過させる](/docs/installation/docker-compose#プローブエージェントcli-にファイアウォールを通過させる) を参照してください。

| フィールド | 送信 | OneUptime の使い方 |
| --- | --- | --- |
| `probeVersion` | すべてのリクエスト | プローブが動作しているリリースを保持します。プローブのページと **カスタムプローブ** は、OneUptime より古いときにそう表示し、メジャーリリース 1 つ分遅れたときに所有者へ 1 回通知します。 |
| `probeCapabilities` | すべてのリクエスト | プローブにできる作業だけを渡します。より新しいプローブが必要なチェックは、プローブを更新するよう伝える文とともに失敗します。 |
| `probeInterfaceAddresses` | 1 分に 1 回 | プローブのネットワークインターフェースのアドレスと、 `PROBE_HOST_IP_ADDRESSES` で渡されたアドレスを保持します。 [セキュリティイベント](/docs/telemetry/security-events) はこれらで、ネットワークフロー内のプローブ自身のポーリング、検出、モニターチェックを見分け、ブロックリストはこれらを決してブロックしません。ループバック、リンクローカル、マルチキャストのアドレスは除かれます。 |
| `recentProblems` | チェックインのとき、新しいものがある場合 | プローブがログに記録した警告とエラー（最大で直近 50 件）、OneUptime に接続できなかった各時点、起動時に表示した設定（一度送られ、その後は毎時）を、Valkey にのみ 24 時間保持します。キーとパスワードは、ログと同じように隠されます。プローブのページの **最近の問題** と **起動時の設定** に、プロジェクト所有者とプロジェクト管理者向けに表示されます。プローブを `PROBE_SEND_RECENT_LOGS=false` で起動した場合は送られません。 |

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
- **モニターの HTTP チェック** : Website、API、外部ステータスページ、SSL 証明書、合成、ドメインのモニター。SSL 証明書と合成のモニターは `HTTPS_PROXY_URL` を使い、それだけが設定されている場合は `HTTP_PROXY_URL` を使います。Custom Code モニターのリクエストは、プロキシを通らず直接送られます。
- **その他のチェックは通りません。** Ping、Port、DNS、SNMP など HTTP ではないチェックは直接接続します。

`NO_PROXY` のエントリーには、ホスト名（`api.internal`）、配下のすべての名前を表す先頭のドットまたは `*.` 付きのドメイン（`.internal.example.com`）、それらに `:port` を付けたもの、アドレス（`10.0.0.5`、`fd00::5`）、アドレス範囲（`10.0.0.0/8`、`fd00::/8`）、すべてを表す `*` を指定できます。範囲に一致するのは URL にその範囲のアドレスを含むモニターで、その範囲に名前解決されるホスト名は一致しません。そうした名前も挙げてください。どのモニターもこのリストを同じように読み、プローブは読み取れないエントリーごとに起動時に警告をログに記録して、そのエントリーを無視します。小文字の `http_proxy`、`https_proxy`、`no_proxy` と、`HTTP_PROXY`、`HTTPS_PROXY` も使えます。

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
| `Cannot assign requested address` | プローブのネットワーク名前空間で IPv6 がオフになっています。 `net.ipv6.conf.all.disable_ipv6` と `net.ipv6.conf.lo.disable_ipv6` を確認してください。[プローブのネットワークを共有するコンテナ](#プローブの内側からテストする)で `cat /proc/sys/net/ipv6/conf/all/disable_ipv6` を実行すると、オフのときは `1` が出力されます。ホストネットワークでは、これらはホストの設定です。 |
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

- **照会されるホスト:** SNMP システム名のない検出済みのホストすべてで、プライベートアドレス (`10.0.0.0/8`、 `172.16.0.0/12`、 `192.168.0.0/16`) またはキャリアグレード NAT アドレス (`100.64.0.0/10`) のものだけです。公開アドレスは照会されません。逆引き DNS 名 (PTR) もないホストが先に照会され、逆引き DNS 名のあるホストはその後に照会されます。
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
| `PROBE_MONITOR_CHECK_TIMEOUT_IN_MS` | `900000` | 1 つのモニターをチェックする期限。それまでに終わらなかったチェックは失敗になり、モニターは次のサイクルで再びチェックされます。合成スクリプトのタイムアウトを上げるとデフォルトも伸びるので、スクリプトが途中で切られることはありません。 |
| `PROBE_SYNTHETIC_MONITOR_SCRIPT_TIMEOUT_IN_MS` | `60000` | 合成モニターのスクリプトのタイムアウト (ミリ秒)。 |
| `PROBE_BROWSER_RUNNER_URL` | なし | プローブの `browser-runner` が応答する場所。例: `http://127.0.0.1:4100`。これがないと、プローブは合成モニターを実行しません。[合成モニターを実行する](#合成モニターを実行する) を参照してください。 |
| `PROBE_BROWSER_RUNNER_KEY_FILE` | なし | `browser-runner` がキーを書き込むファイル。プローブはチェックのたびにこのキーを送ります。 |
| `PROBE_BROWSER_RUNNER_KEY` | なし | キーそのもの。フォルダーを共有しないプローブと `browser-runner` で使います。両方に同じキーを設定してください。 |
| `PROBE_SYNTHETIC_MONITOR_CHROMIUM_SANDBOX_ENABLED` | `false` | `browser-runner` の設定です。そちらで `true` にすると、合成モニターの Chromium を専用のサンドボックス内で実行します。そのコンテナーが、Playwright のものなど、サンドボックスを許可する seccomp プロファイルで動いている場合にだけオンにしてください。そのようなプロファイルがないと Chromium は起動できません。オフの間は、`browser-runner` が起動時に警告をログに出します。 |
| `PROBE_SYNTHETIC_MONITOR_MAX_QUEUE_SIZE` | `16` | このプローブが新しい取得を止めるまでにブラウザー枠を待機できる合成モニター実行の最大数。最小値は 1。デフォルトはプローブの合成モニター同時実行数の 4 倍（最小 4）です。 |
| `PROBE_CUSTOM_CODE_MONITOR_SCRIPT_TIMEOUT_IN_MS` | `60000` | Custom Code モニターのスクリプトのタイムアウト (ミリ秒)。 |
| `PROBE_ALLOW_PRIVATE_NETWORK_MONITORS` | `false` | `true` にすると、このプローブの Website、API、外部ステータスページ、Custom Code のモニターがプライベートアドレスに届けるようになります。 [プライベートネットワークへのアクセス](/docs/self-hosted/private-network-access) を参照してください。 |
| `PROBE_CERTIFICATE_REVOCATION_CHECK_ENABLED` | `true` | このプローブの SSL 証明書、Website、API のモニターは、ブラウザーと同じように、証明書の発行者にその証明書を失効させたかどうかを問い合わせます。`false` にすると問い合わせをやめます。インターネットにアクセスできないプローブなどで使います。プローブが到達できない発行者が失効と見なされることはありません。プローブは到達できないレスポンダーごとに数秒待ちますが、それはおよそ 5 分に 1 回です。[SSL 証明書モニター](/docs/monitor/ssl-certificate-monitor) を参照してください。 |
| `PROBE_CRL_CACHE_MAX_MB` | `64` | このプローブが証明書失効リスト（CRL）を保持するメモリ（メガバイト）。最小値は 1。各 CRL は発行者の次回更新まで（最長 1 時間）保持され、その後は変更されている場合にのみ再ダウンロードされます。モニターが使う CRL が収まらない場合、プローブは一部を期限前にダウンロードし、1 時間に 1 回まで警告をログに記録します。 |
| `PROBE_NETWORK_DEVICE_POLL_CONCURRENCY` | `25` | プローブが同時にポーリングするネットワークデバイスの数。多くのデバイスをポーリングするプローブでは値を上げてください。 |
| `PROBE_MAX_CONCURRENT_TRACEROUTES` | `8` | ネットワークモニターのチェック失敗後にプローブが同時に実行するトレースルートの最大数、1 から 64 まで。 |
| `PROBE_HOLD_RESULTS_WHEN_OFFLINE` | `true` | `false` にすると、プローブがそれまでのインターネット接続を失っている間も、公開アドレスのチェックの失敗をプローブの復帰まで保留せず、すべて報告します。 [プローブがインターネットに接続できなくなったとき](#プローブがインターネットに接続できなくなったとき) を参照してください。 |
| `PROBE_INTERNET_ACCESS_CHECK_ENABLED` | `true` | インターネットに接続できないネットワークでは `false` にします。プローブは、自分がオンラインかどうかをインターネット上のどのサイトにも問い合わせなくなり、失敗したチェックをすべてそのまま報告します。 [プローブがインターネットに接続できなくなったとき](#プローブがインターネットに接続できなくなったとき) を参照してください。 |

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
| `PROBE_INGEST_MAX_QUEUE_SIZE` | `2000` | OneUptimeが混雑している間や接続できない間にプローブのメモリに保持する未送信チェック結果の最大件数（1〜50000）。合計で最大256 MBを使用します。 |
| `PROBE_NETWORK_DEVICE_INGEST_BATCH_SIZE` | `25` | プローブが1回のバッチリクエストでOneUptimeにまとめて送信するネットワーク機器ポーリング結果の最大件数（1〜100）。 |
| `PROBE_NETWORK_DEVICE_INGEST_FLUSH_INTERVAL_MS` | `500` | プローブがネットワーク機器ポーリング結果の途中バッチを送信するまでの最大待機時間（ミリ秒、0〜10000）。 |
| `PROBE_NETWORK_DEVICE_INGEST_MAX_QUEUE_SIZE` | `1000` | OneUptimeが混雑している間にプローブのメモリに保持する未送信ネットワーク機器ポーリング結果の最大件数（1〜20000）。合計で最大256 MBを使用します。 |
| `PROBE_SEND_RECENT_LOGS` | `true` | `false` にすると、プローブがログに記録した警告とエラー、OneUptime に接続できなかった時点、起動時の設定を、チェックインで一切送りません。それらはプローブ自身のログに残ります。 [チェックイン時にプローブが送るもの](#チェックイン時にプローブが送るもの) を参照してください。 |

セルフホストの OneUptime が動かすプローブでは、`PROBE_SEND_RECENT_LOGS` は、Docker Compose なら `config.env` の `GLOBAL_PROBE_1_SEND_RECENT_LOGS`（`GLOBAL_PROBE_2_NAME` で名前を付けたプローブでは `GLOBAL_PROBE_2_SEND_RECENT_LOGS`）、Helm チャートなら値の `probes.<name>.sendRecentLogs` です。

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

Syslog レシーバーが転送するメッセージは 1 分あたり最大 `PROBE_SYSLOG_RATE_LIMIT_PER_MINUTE` 件 (既定値は `600`) です。それを超えても、その 10 分の 1 未満しか送っていないデバイスのメッセージはさらに同じ数まで、ネットワークイベントとして読み取ったメッセージもさらに同じ数まで転送します。残りは破棄して、破棄した件数と最も多く送ったアドレスをログに出します。

OneUptime に接続できない間は、プローブが OneUptime より先に起動した場合も含めて、プローブは届いた SNMP トラップ、Syslog メッセージ、フローレコードを保持し、OneUptime が応答すると古いものから順に送信します。保持するのは最大でトラップ 2,000 件、メッセージ 5,000 件、フローレコード 15,000 件で、サイズが大きい場合はこれより少なくなります。それを超えると最も古いものから破棄し、破棄した件数をログに出します。これらはプローブのメモリにしかないため、プローブを再起動すると失われます。

その間にチェックで見つかったこともプローブは保持し、各チェックの時刻とともに送信します。結果はそのモニターの次のチェックの時刻まで、最長で 1 日待機し、より新しい結果が続いた場合は省かれます。待機するのは最大 `PROBE_INGEST_MAX_QUEUE_SIZE` 件で、これらもプローブのメモリにしかありません。

`PROBE_NAME` と `PROBE_DESCRIPTION` を読むのは、 `REGISTER_PROBE_KEY` で自分自身を登録するプローブ (セルフホストのインストールがすべてのプロジェクト向けに実行するプローブなど) だけです。このようなプローブは起動するたびに自分の名前と説明を設定し直すため、変更は Admin Dashboard ではなく、これらの変数で行います。カスタムプローブは、名前と説明をダッシュボードから受け取ります。

## トラブルシューティング

### 切断されたプローブを調べる

プローブから OneUptime へのリクエストが成功しなくなると、プローブは `Disconnected` とされます。失敗した各リクエストがどこで止まったかはプローブのログに書かれているので、推測する必要はほとんどありません。

プローブが再び OneUptime に接続できるようになると、ホストでシェルを使わずに、同じ内容をプローブのページで読めます。 **最近の問題** には、OneUptime に接続できなかった期間、失敗したリクエストの数、どこで止まったか、接続のセルフテストの結果が表示され、プローブがログに記録した警告とエラーが一覧表示されます。 **起動時の設定** には、起動時に表示した環境のブロックが表示されます。どちらもプロジェクト所有者とプロジェクト管理者に 24 時間表示されます。グローバルプローブのものは、Admin Dashboard の **OneUptime のヘルス > グローバルプローブ** にあります。プローブが OneUptime に接続できない間は何も送れないため、ログを読んでください。

:::steps
#### 起動時に出力される環境ブロックを読む

どのプローブも起動時に、 `Settings of this probe` で始まる 1 行に自分の設定を表示します。使用している OneUptime の URL、リクエストの期限、プロキシの設定、継承した DNS リゾルバー、プローブのバージョン、動作している OS が含まれます。プローブのページの **起動時の設定** にも表示されます。問題を報告するときは、必ずこの設定を含めてください。

#### 失敗レポートを見つける

OneUptime へのリクエストが失敗するたびに、 `stalledAt` とその意味を含む行がログに出ます。 `stalledAt` は、リクエストが通過できなかった段階です。

| `stalledAt` | 意味 |
| --- | --- |
| `SocketAssignment` | マシンから何も出ていません。ソケットプールが飽和していたか、設定したプロキシが CONNECT トンネルを確立しませんでした。 |
| `TcpConnect` | マシンは SYN を送りましたが、何も返ってきませんでした。ファイアウォールやセキュリティ機器がパケットを捨てているか、ホストに到達できません。 |
| `TlsHandshake` | TCP は接続しましたが、TLS が完了しませんでした。多くの場合、TLS を検査する中間装置です。 |
| `RequestSend` | 接続はしましたが、リクエストが最後まで書き込まれませんでした。相手側が読み取りを止めています。 |
| `WaitingForServerResponse` | リクエストは届きましたが、サーバーから何も返ってきませんでした。 **プローブのネットワークは正常です** 。OneUptime サーバー、そのロードバランサー、リバースプロキシを確認してください。 |
| `ResponseBody` | サーバーは応答を始めましたが、途中で止まりました。 |
| `Unknown` | プローブはリクエストがどこで止まったかを判別できませんでした。次は下の接続の自己テストを読んでください。 |

#### 接続の自己テストを読む

3 回続けて失敗すると、プローブは同じサーバーを 1 層ずつ (DNS、TCP、TLS、そして実際の HTTP の往復の順に) テストし、各段階を所要時間とともにログに出します。最初に失敗した段階が答えです。プロキシを設定している場合、プローブはプロキシまでの区間をテストします。実際にプローブが通るのはその区間だけだからです。このテストは最大で 5 分に 1 回実行されます。

#### 失敗になる前に遅いリクエストに気づく

成功しても `PROBE_API_SLOW_REQUEST_THRESHOLD_IN_MS` より時間がかかったリクエストは、経過時間とともにログに出ます。20 秒のリクエストをログに出し始めたプローブは、45 秒の期限を超えつつあります。
:::

OneUptime サーバー側でも、応答の遅かったプローブのリクエストや、応答が送られる前にプローブがあきらめたリクエストが、プローブの id とともにログに記録されます。この 2 つのログを合わせれば、接続のどちら側に問題があるかがわかります。

### プローブが遅れている

プローブのモニターがチェック時刻を 1 分以上過ぎても待っていて、設定より少ない頻度でしかチェックされていないとき、プローブは **遅延中** です。そのとき **カスタムプローブ** テーブルのプローブの **ステータス** には、どれだけ遅れているかが、たとえば 15 分のように表示されます。これは、最も長く待っているモニターがチェック時刻を過ぎてから待った時間です。プローブのページの **モニターのチェック** にも、同じ内容といつからかが表示されます。セルフホストの OneUptime が自分で動かすプローブについては、管理者ダッシュボードの OneUptime のヘルスにも、どれだけ遅れているか、いつからかとともに表示されます。 プローブがポーリングするネットワークデバイスも同じです。デバイスがポーリング時刻を 1 分以上過ぎても待っていると、プローブの **ステータス** も **遅延中** になり、プローブのページに **ネットワークデバイスのポーリング** がどれだけ遅れているか、いつからかとともに表示されます。そのとき順番を待っているデバイスは、オフラインになるのではなくモニターのステータスを保ち、プローブの所有者には 1 回だけ通知されます。[ネットワークデバイス モニター](/docs/monitor/network-device-monitor#1-台ずつ) を参照してください。グローバルプローブが遅延するとマスター管理者に知らされ、[プローブステータスモニター](/docs/monitor/probe-status-monitor) は自分のプローブが遅延したときにアラートを出せます。

OneUptime がプローブに作業を渡していないために、プローブが遅れることもあります。OneUptime の App レプリカがプローブからの作業の要求のほとんどにビジー状態で応答し、すべてのプローブが同時に遅れます。このときプローブのページには、プローブ側で変えることの代わりに、そのことといつからかが表示されます。プローブ側で変更する必要はなく、OneUptime が再び作業を配るとすぐに遅れを取り戻します。セルフホストの OneUptime では、管理者ダッシュボードの OneUptime のヘルスがそれらの App レプリカの名前を挙げ、まず再起動することから、何をすべきかを伝えます。マスター管理者には [停止の通知](/docs/emails/email-providers#メールやプローブが止まったときに知らせを受ける) で知らされ、それぞれのレプリカはログに `Probe alarm:` の行を書きます。

プローブは一度に最大 `PROBE_MONITORING_WORKERS` × `PROBE_MONITOR_FETCH_LIMIT` 件 (既定では 500 件) のモニターをチェックし、空きができるとすぐに次のモニターを求めます。プローブは毎分同じ時点でモニターを求め、時刻が来たものを片付けるのが次の 1 分にかかったときは、それ以降は 1 分のうちのより早い時点で求めるため、モニターは引き続き毎分チェックされます。チェックできる数より多くのモニターの時刻が来たとき、たとえば多くのチェックがタイムアウトまでかかるときに遅れます。遅れを取り戻すには:

- プローブを更新します。古いプローブは 1 分に 1 回しかモニターを求めないため、1 分に最大 `PROBE_MONITORING_WORKERS` × `PROBE_MONITOR_FETCH_LIMIT` 件しかチェックしません。
- 一度にチェックするモニターを増やします。`PROBE_MONITORING_WORKERS` を引き上げてから、プローブを再起動します。セルフホストの OneUptime が動かすプローブでは、Docker Compose なら `config.env` の `GLOBAL_PROBE_1_MONITORING_WORKERS`（`GLOBAL_PROBE_2_NAME` で名前を付けたプローブでは `GLOBAL_PROBE_2_MONITORING_WORKERS`）、Helm チャートなら値のプローブの `monitoringWorkers` です。
- CPU とメモリを増やすか、同じ `PROBE_ID` と `PROBE_KEY` でプローブをもう 1 つ動かします。コピー同士でモニターを分け合います。

プローブは一度に最大 `PROBE_NETWORK_DEVICE_POLL_CONCURRENCY` 台 (既定では 25 台) のネットワークデバイスをポーリングし、空きができるとすぐに次のデバイスを求めます。ポーリングできる数より多くのデバイスの時刻が来たとき、たとえば多くのデバイスが応答せず、ポーリングがタイムアウトまでかかるときに遅れます。遅れを取り戻すには:

- プローブを更新します。古いプローブは 1 分に 1 回しかデバイスを求めないため、1 分あたり最大 `NETWORK_DEVICE_POLL_FETCH_LIMIT` 台 (既定では 250 台) しかポーリングしません。
- 一度にポーリングするデバイスを増やします。`PROBE_NETWORK_DEVICE_POLL_CONCURRENCY` を引き上げてから、プローブを再起動します。セルフホストの OneUptime が動かすプローブでは、Docker Compose なら `config.env` の `GLOBAL_PROBE_1_NETWORK_DEVICE_POLL_CONCURRENCY`（`GLOBAL_PROBE_2_NAME` で名前を付けたプローブでは `GLOBAL_PROBE_2_NETWORK_DEVICE_POLL_CONCURRENCY`）、Helm チャートならプローブの値の `networkDevicePollConcurrency` です。
- CPU とメモリを増やすか、同じ `PROBE_ID` と `PROBE_KEY` でプローブをもう 1 つ動かします。コピー同士でデバイスを分け合います。
- デバイスの一部を別のプローブに移します。

デバイスのポーリングが遅れている間、プローブのページには、1 分あたりにポーリングしているデバイス数、各デバイスを設定どおりの頻度でポーリングするのに必要な数、遅れずにポーリングするために `PROBE_NETWORK_DEVICE_POLL_CONCURRENCY` をいくつに設定し、コピーをいくつ動かせばよいかが表示されます。オーナーに届く通知にも同じ内容が書かれています。セルフホストの OneUptime が自分で動かすプローブについては、管理者ダッシュボードの OneUptime のヘルスに、何を設定すればよいかが表示されます。

### プローブがインターネットに接続できなくなったとき

インターネットに接続できるプローブは、起動時と十分ごとに、まだ接続できるかを確認します。プロキシの設定を通じて、google.com、facebook.com、microsoft.com、youtube.com、apple.com に HTTPS で問い合わせます。そのどれかに接続できていたのに、どれにも接続できなくなった場合、プローブは外への経路を失っています（ファイアウォールやプロキシの変更、ホストの DNS リゾルバーの障害、NAT ゲートウェイの停止など）。そうなると、公開アドレスのチェックはすべて失敗します。そのときプローブは次のようにします。

- そのことを示す行を一行ログに記録し、いつからか、なぜかをチェックインで報告します。Admin Dashboard の OneUptime のヘルスにそのプローブが表示され、カスタムプローブのページの **インターネット接続** にもそう表示されます。
- OneUptime Cloud のプローブと同じように、公開アドレスのチェックの失敗結果を、サイトに再び接続できるまで保留します。そのため、それらのモニターは一斉にダウンせず、ステータスを保ちます。チェックが失敗するとサイトにもう一度問い合わせるため、保留は最初の失敗から始まります。プライベートアドレス（RFC 1918、CGNAT、IPv6 のユニークローカルアドレス、単一ラベルの名前、`.local` や `.internal` で終わる名前、そうしたアドレスに名前解決される名前）のチェックは引き続き報告され、Test Monitor の実行もすべて報告されます。合成モニターとカスタム コード モニターの失敗したチェックも、スクリプトに書かれたアドレスがすべて公開アドレスであれば保留されます。

`PROBE_HOLD_RESULTS_WHEN_OFFLINE=false` を設定すると、失敗したチェックをすべてそのまま報告します。エアギャップのネットワークにあるプローブのように、起動してからこれらのサイトに一度も接続できていないプローブは、結果を保留しません。これまでどおりすべてのチェックを報告します。

インターネットから切り離したネットワークでは、`PROBE_INTERNET_ACCESS_CHECK_ENABLED=false` を設定してください。ファイアウォールに、これらのサイトに接続しようとする通信が現れなくなります。プローブは、起動時にも、十分ごとにも、チェックが失敗した後にも、どのサイトにも問い合わせません。ping を送れないプローブは、インターネット上のメールサーバーがポート 25 で応答しないと Google、Microsoft、Apple のメールサーバーも試しますが、それも行いません。失敗したチェックはすべてそのまま報告し、カスタムプローブのページの **インターネット接続** には **確認はオフ** と表示されます。

セルフホストの OneUptime が動かすプローブでは、Docker Compose なら `config.env` に `GLOBAL_PROBE_1_HOLD_RESULTS_WHEN_OFFLINE=false`（`GLOBAL_PROBE_2_NAME` で名前を付けたプローブでは `GLOBAL_PROBE_2_HOLD_RESULTS_WHEN_OFFLINE`）を設定して `npm start` を実行し、Helm チャートなら値に `probes.<name>.holdResultsWhenOffline: false` を設定して `helm upgrade` を実行します。`GLOBAL_PROBE_1_INTERNET_ACCESS_CHECK_ENABLED=false` と `probes.<name>.internetAccessCheckEnabled: false` で、この確認を同じようにオフにできます。

複数のプローブが同じモニターをチェックしている場合、OneUptime は、ほかのプローブが成功するチェックに失敗するプローブも示します。過去 10 分間にほかのプローブが稼働中と確認したモニターのうち 10 個以上について、そのチェックの 80% を超えて失敗している場合です。OneUptime のヘルスと、カスタムプローブのページの **ほかのプローブ** にそう表示されます。

### プローブの内側からテストする

プローブが到達できるアドレスや見つけられる名前は、お使いのコンピューターとは異なることがあります。次のコマンドをプローブのコンテナで実行すると、プローブから何が見えるかがわかります。

| コマンド | わかること |
| --- | --- |
| `ping -c 3 <address>` | アドレスが ping に応答するかどうか。 |
| `traceroute <address>` | アドレスまでの経路。 |
| `oneuptime lookup <name>` | 名前のアドレス。プローブのチェックが見つけるものと同じです。 |
| `oneuptime lookup <address>` | アドレスの名前。プローブの DNS サーバーごとに表示します。ネットワークスキャンはホストをこの名前で表示します。 |
| `oneuptime in-container fetch <URL>` | URL が返す HTTP ステータス、または応答しない理由。 |
| `oneuptime in-container date` | プローブの時計。 |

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

19.1 より前のプローブにあるのは `nslookup` で、`oneuptime lookup` はありません。

プローブのイメージには、シェルもほかのツールもありません。自分のツールを使うには、プローブのネットワークを共有するコンテナを起動します。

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

### その他の問題

:::details プローブが起動直後に停止する
ログには、足りないものが示されます: `PROBE_KEY is not set`、`Neither ONEUPTIME_URL nor PROBE_INGEST_URL is set`、または `PROBE_ID is not set` です。三つとも設定されていても ID とキーがどのプローブとも一致しない場合、OneUptime はそれを拒否し、プローブはすぐに停止して、OneUptime の応答 `No probe has this ID and key` をログに記録します。 **ID とキーを表示** で ID とキーをもう一度コピーしてください。

ID がプローブのもので、キーがそのプローブのキーでない場合は、プローブのページの接続ステータスの下にもそう表示されます。プローブが最後に拒否された日時と、どのアドレスからだったかが 24 時間表示されます。
:::

:::details OneUptime に接続できない間にプローブが起動した
プローブは試行を続け、OneUptime が応答するとすぐに接続します。最初の失敗から 30 秒後、その後はおよそ一分ごとに試行します。各失敗は、何が問題だったかと次に試行する時刻とともに、`Failed to register probe` で始まる行としてログに記録されます。接続するまで、`/status/ready` はまだ登録されていないと応答します。
:::

:::details ホストの再起動後にプローブが「切断済み」になる
プローブが再起動ポリシーなしで起動されたため、停止したままになっています。`docker start oneuptime-probe` で起動してから、`docker update --restart unless-stopped oneuptime-probe` でポリシーを付けると、次の再起動後は自動的に起動します。
:::

:::details 誰かがキーをリセットするまでプローブは動いていた
プローブのページの **プローブキーをリセット** は新しいキーを作り、古いキーはすぐに使えなくなります。 **ID とキーを表示** で新しいキーをコピーし、 `PROBE_KEY` に設定して、プローブを再起動してください。

それまでは、プローブのページの接続ステータスの下にそう表示されます。プローブが最後に拒否された日時、どのアドレスからだったか、送ってくるキーがリセット前のものであることです。
:::

:::details セルフホストのグローバルプローブが二つ表示され、古いほうが「切断済み」のままになる
グローバルプローブはキーだけで識別されます。新しいキーで起動すると、同じ名前の新しいグローバルプローブとして登録され、すべてのモニターは古いほうに残り、古いほうは **切断済み** のままになります。これは、Argo CD や `gitops: argocd` なしの `helm template` で Helm チャートを使った場合のように、キーがもう一度生成されたときに起こります。そのときサーバーのログには、新しいプローブの名前とすべきことが示されます。OneUptime がモニターを自動で移すことはありません。`REGISTER_PROBE_KEY` を持つ人なら誰でも任意の名前のプローブを登録できるため、名前は何の証明にもならないからです。一日を超えて **切断済み** のグローバルプローブは、新しいモニターに割り当てられなくなります。

モニターを再びチェックさせるには、Admin Dashboard の **設定 > グローバルプローブ** で次のどちらかを行います。

- プローブに古いキーを戻します。古い行で **ID とキーを表示** を選び、そのキーをプローブの `PROBE_KEY`（Helm チャートの値ではプローブの `key`、`config.env` では `GLOBAL_PROBE_1_KEY`）に設定して、プローブを再起動してから、新しい行を削除します。
- または、古い行で **モニターを移動** を選び、新しいプローブを選びます。古いプローブのモニターは、すべてのプロジェクトのものが一度に新しいプローブに移ります。すでに両方で実行されているモニターは両方を保ちます。その後、古い行を削除します。

キーが再び変わらないよう固定してください。Helm チャートでは、プローブの `key` か `existingSecret`、または `gitops: argocd` を設定します（チャートの [Argo CD と `helm template`](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/configuration.md#argo-cd-and-helm-template) を参照）。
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
