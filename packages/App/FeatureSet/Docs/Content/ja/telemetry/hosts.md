# ホスト

Linux、Windows、macOS のマシンを 1 つのコマンドで OneUptime に追加します。コマンドがホストに OpenTelemetry Collector をインストールし、OneUptime がコレクターに設定を送って最新に保ちます。`config.yaml` を書いたり、各ホストにコピーしたり、そろえたりする必要はありません。ホストが収集する内容を変えるには、コレクター設定を一度編集するだけで、その設定が当てはまるすべてのホストに 2 分以内に反映されます。

:::cards
- [ホストを追加する](#ホストを追加する): Linux、Windows、macOS で 1 つのコマンド。
- [対応が必要なホストを見る](#対応が必要なホストを見る): まず壊れているもの、次に各ホストのヘルス、CPU、メモリ、ディスク。
- [ホストが収集する内容を変える](#ホストが収集する内容を変える): システムとラベルごとのコレクター設定。すべてのバージョンを保存します。
- [ホストのコレクターを確認する](#ホストのコレクターを確認する): 実行中の設定、そのバージョン、設定が起動しなかった理由。
- [設定に許されること](#設定に許されること): ホストを読み取り、この OneUptime にだけ送信します。
:::

## しくみ

コマンドは OpenTelemetry Collector のリリースから 2 つのプログラムをインストールし、それぞれをリリースが公開する SHA-256 で検証します。ホストを読み取るコレクターの `otelcol-contrib` と、コレクターを実行し、OneUptime が OpAMP (OpenTelemetry Agent Management Protocol) で送る設定にコレクターを保つ `opampsupervisor` です。どちらもサービス `oneuptime-collector` として動作します。

```mermaid title="1 つのコマンドのあとは OneUptime がホストを設定し続ける"
flowchart TB
    command["ホスト上の<br/>インストールコマンド"] --> supervisor["opampsupervisor"]
    supervisor -->|"2 分ごとに<br/>設定を要求"| oneuptime["OneUptime"]
    oneuptime -->|"ホストが<br/>実行する設定"| supervisor
    supervisor --> collector["otelcol-contrib"]
    collector -->|"HTTPS 経由の OTLP"| oneuptime
```

スーパーバイザーは約 2 分ごとに取り込みキーを使って OneUptime にホストの設定を要求し、ホストが実行している設定と、それが起動したかどうかを報告します。ホストはスーパーバイザーが初めて接続したときにマシン名で **ホスト** に登録され、メトリクスとログが届くにつれてページが埋まっていきます。

各ホストは、次の順序で選ばれる 1 つの設定を実行します。

| ホストが実行するもの | 条件 |
| --- | --- |
| ホストの **コレクター** ページでそのホスト用に選択した設定 | 誰かが設定を選択した場合。 |
| **コレクター設定** のうち、そのホストに当てはまる最初の設定 | 設定がホストのシステム向けで、ラベルを指定している場合はホストがそのいずれかを持つときに当てはまります。 |
| そのシステム向けの OneUptime の既定 | 当てはまる設定がない場合。 |

OneUptime の既定は、どのシステムでも CPU、メモリ、ディスク、ファイルシステム、ネットワーク、プロセスを読み取ります。Linux ではホストにあればジャーナルと systemd ユニット、Windows では System、Application、Security のイベントログ、ホストにあれば Sysmon、Microsoft Defender、PowerShell のログ、Windows サービス、macOS では `/var/log` のインストールと Wi-Fi のログを読み取ります。ドメインコントローラーでは、ディレクトリのイベントログと数値も読み取ります。設計上いっぱいのファイルシステム (snap パッケージや macOS の `/dev` など) は除外されるため、High Filesystem Usage テンプレートが発火し続けることはありません。既定は OneUptime のリリースに合わせて更新されるため、既定を使うホストには OneUptime による改善が届きます。

## 始める前に

- 取り込みキー。**ホストを追加** で作成されるほか、**プロジェクト設定 → テレメトリと APM → 取り込みキー** で作成したキーを選べます。
- ホストの管理者権限。Linux と macOS では `sudo`、Windows では管理者として実行した PowerShell です。
- systemd を使う Linux、Windows 10 または Windows Server 2019 以降、あるいは Apple シリコンまたは Intel の macOS。
- ホストから OneUptime の URL への送信方向の HTTPS (直接またはプロキシ経由)。

## ホストを追加する

:::steps
### ホストを追加を開く

**製品 → インフラストラクチャ → ホスト** を開き、**ホストを追加** を選択します。ホストで動いているものとして Linux、Windows、macOS のいずれかを選びます。Kubernetes クラスターのノードは代わりに [Kubernetes Agent](/docs/telemetry/kubernetes-agent) で監視します。Android キオスク、POS 端末、ハンディ端末には [Android エージェント](/docs/telemetry/android-agent) を使用します。

### 取り込みキーを選ぶ

キーを選ぶか、ダイアログから作成します。下のコマンドにそのキーが入ります。

### ホストでコマンドを実行する

ダイアログからコマンドをコピーし、ホストで実行します。約 1 分かかります。次のコマンドは同じもので、例の部分が OneUptime の URL とキーに置き換わります。

:::tabs
@tab Linux
```bash
curl -fsSL https://oneuptime.com/docs/static/scripts/host-collector/install.sh | sudo sh -s -- --url https://oneuptime.com --key YOUR_INGESTION_KEY
```
@tab macOS
```bash
curl -fsSL https://oneuptime.com/docs/static/scripts/host-collector/install.sh | sudo sh -s -- --url https://oneuptime.com --key YOUR_INGESTION_KEY
```
@tab Windows
```powershell
[Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12; & ([scriptblock]::Create((Invoke-RestMethod -Uri 'https://oneuptime.com/docs/static/scripts/host-collector/install.ps1'))) -Url 'https://oneuptime.com' -Key 'YOUR_INGESTION_KEY'
```
:::

各 OneUptime は独自のインストーラーを配布するため、セルフホストの OneUptime は自分のリリースのインストーラーを渡します。2 か所の `https://oneuptime.com` を自分の URL に置き換えてください。

### ホストを待つ

ダイアログの最後のステップはホストを追跡します。ホストが接続したときと最初のデータが届いたとき (通常 1 分以内) に、ホストへのリンクとともに表示されます。ホストのコレクターが問題を報告した場合 (起動しなかった設定など) は、その内容がホストの **コレクター** ページへのリンクとともに表示されます。数分たってもホストが接続しない、またはデータを送信しない場合は、確認すべきことが、ホスト上でコレクターのログを読むコマンドとともに表示されます。一覧では最初のメトリクスが届くまで **開始中** と表示され、その後はヘルスが表示され、確認が必要なものがなければ **正常** となり、コレクターは **実行中** になります。ホストの **トポロジー** ページは、ホストで動いているもの、ホストを呼び出すもの、ホストが呼び出すものを 1 つのマップに描きます。[トポロジー](/docs/telemetry/topology#リソースごとのマップを開く) を参照してください。
:::

## ホストとして数えられるもの

**ホスト** 一覧には、マシン上のコレクターから自身のテレメトリを送るマシンが表示されます。ほかのテレメトリも `host.name` でマシンを示しますが、ホストを追加することはありません。

- Docker または Podman ホストのテレメトリ。`container.runtime` を含み、**Docker** または **Podman** に表示されます。
- Kubernetes のクラスター、ノード、Pod のテレメトリ。`k8s.cluster.name`、`k8s.node.name`、`k8s.pod.name` のいずれかを含み、**Kubernetes** に表示されます。
- コンテナ自身のテレメトリ (`container.id` を含む) と、アプリケーションのテレメトリ (`telemetry.sdk.name` を含む)。アプリケーションのサービスに表示されます。

以前のリリースでは、これらの一部がホストとして追加されていました。Docker と Podman のホスト、Kubernetes のノードと Pod、そして OneUptime へ直接エクスポートするアプリの Pod ごとのホストで、ロールアウトのたびに 1 つずつ増えていました。アップグレードでこれらはアーカイブされ、それぞれのフィードに理由を記したエントリが書き込まれました。自分で追加したホスト、OneUptime がコレクターを管理しているホスト、ホスト自身の値を送っていたホストは、すべて残されています。アーカイブされたホストは **ホスト** 一覧の **詳細 → アーカイブ済み** にあり、**アーカイブ解除** で元に戻せます。

## 対応が必要なホストを見る

**ホスト** 一覧は **対応が必要** から始まります。壊れているか確認が必要なホストすべてを緊急度の高い順に並べ、それぞれに理由と、そのページへ 1 ステップで移る方法を示します。報告が止まったホストには、最後に報告した時刻が表示されます。対応が必要なものがなければカードは表示されません。

その下で、各ホストの **ステータス** が状態を一言で示し、その下に理由が表示されます。**CPU**、**メモリ**、**ディスク** には最後に報告された値が表示されます。

| ステータス | 条件 |
| --- | --- |
| **正常** | 報告しており、確認が必要なものはありません。 |
| **機能低下** | 確認が必要なものがあります。ファイルシステムまたはその inode が 85% を超えて使用中、メモリが 90% を超えて使用中、スワップが 80% を超えて使用中、15 分間のロードアベレージがコア数の二倍を超えている、失敗した systemd ユニットがある、または開始しなかったコレクター設定がある場合です。 |
| **異常** | 重大な問題があります。ファイルシステムまたはその inode が 95% を超えて使用中、またはメモリが 95% を超えて使用中の場合です。 |
| **報告なし** | 15 分間何も届いていないか、プローブが 5 分より長い間隔で読み取るホストでは、読み取りが 2 回続けて欠けています。最後の値はもう実態を表さないため、行には数値が表示されず、最後に報告した時刻が表示されます。 |
| **開始中** | コレクターが直近十分以内に登録され、最初のメトリクスが届く途中です。その後も何も送っていないホストは **まだデータがありません** と表示されます。 |
| **報告中** | 報告はしていますが、これらのルールが判定する値を送っていません。たとえば `hostmetrics` なしでコレクターを設定したホストです。 |

値はホストの最後の報告で、OneUptime がホストに約 1 分ごとに保存するため、一覧で時間範囲を選ぶ必要はありません。バーは確認が必要なところで黄、重大なところで赤になります。**CPU** は全コアのビジー時間で、90% を超えると黄になり、赤にはなりません。忙しい CPU は働いているホストであり、作業が詰まっているかどうかはロードアベレージが示します。**ディスク** は最も使用率の高いファイルシステムで、その下にマウントポイントが表示されます。`df` の `Use%` と同じく、root 用の予約領域は含みません。

ホストの **概要** も同じことを示します。コレクターの状態の横にヘルス、稼働時間、そしてホスト自身のファイルシステム、メモリ、スワップ、負荷、コレクター、失敗した各 systemd ユニット (そのユニットのページを開きます) についての **対応が必要** です。**ホストのアラート** には、OneUptime がホストに[推奨するアラート](/docs/monitor/host-monitor#既製のアラートテンプレート)と、そのうちこのホストを監視しているものが表示されます。そのボタンを選ぶと、残りを選択した状態で **推奨事項** が開きます。

ホストの稼働時間は `system.uptime` から求めます。これは OneUptime の既定の設定にある `system` スクレイパーが送ります。独自の設定にもこのスクレイパーが必要です。[ホスト用 OpenTelemetry コレクター](/docs/telemetry/host-otel-collector) を参照してください。

## ホストにラベルを付ける

コマンドにラベルを追加すると、ホストは接続した時点からそのラベルを持ちます。

:::tabs
@tab Linux
```bash
curl -fsSL https://oneuptime.com/docs/static/scripts/host-collector/install.sh | sudo sh -s -- --url https://oneuptime.com --key YOUR_INGESTION_KEY --label env=production --label team=payments
```
@tab macOS
```bash
curl -fsSL https://oneuptime.com/docs/static/scripts/host-collector/install.sh | sudo sh -s -- --url https://oneuptime.com --key YOUR_INGESTION_KEY --label env=production --label team=payments
```
@tab Windows
```powershell
[Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12; & ([scriptblock]::Create((Invoke-RestMethod -Uri 'https://oneuptime.com/docs/static/scripts/host-collector/install.ps1'))) -Url 'https://oneuptime.com' -Key 'YOUR_INGESTION_KEY' -Label 'env=production','team=payments'
```
:::

`env=production` はラベル `env:production` になります。ラベルは追加されるだけで、外されることはありません。別のラベルを付けてコマンドを再実行すると、ホストは両方を持ちます。**ホスト** の一覧や **ラベルルール** でもホストにラベルを付けられます。ラベルを指定したコレクター設定は、そのいずれかを持つホストだけが対象になるため、同じコマンドでもラベルを変えれば、ホストのグループごとに別の設定を割り当てられます。

## ホストが収集する内容を変える

:::steps
### コレクター設定を作成する

**製品 → インフラストラクチャ → ホスト → 構成 → コレクター設定** を開き、**コレクター設定を作成** を選択します。名前、対象とするホストのシステム、一部のホストだけを対象にする場合はそのラベルを指定します。設定はそのシステム向けの OneUptime の既定から始まります。

### config.yaml を編集する

設定のページで **設定を編集** を選択し、YAML を変更して保存します。OneUptime はまず内容を確認し、送信できない設定は理由を示して拒否します。[設定に許されること](#設定に許されること) を参照してください。Linux の設定では、`journald` レシーバーの `operators` を残してください。各ジャーナル行を systemd ユニットの下に分類し、失敗したユニットのページはそれを読んで失敗の理由を示します。operators のない設定には、Linux の既定の **設定を表示** からコピーできます。

### ホストに届くのを確認する

保存した変更はそれぞれ新しいバージョンになり、対象のホストに 2 分以内に届きます。設定の **ホスト** タブには、各ホスト、そのコレクターの状態、実行中のバージョンが表示されます。
:::

ホストは一覧の中で当てはまる最初の設定を実行します。**コレクター設定** の行をドラッグして順序を変更できます。`env:production` の Web サーバー向けのように範囲の狭い設定を先に、すべての Linux ホスト向けのように範囲の広い設定を後に置きます。各行には、その設定を実行しているホストの数と、そのうち失敗したホストの数が表示されます。一覧の下の **OneUptime の既定** カードには、当てはまる設定がないときにホストが実行する内容と、それを実行しているホストの数が表示されます。システムごとにこれを変えるには、その既定の **設定を表示** を選択してから **この既定から設定を作成** を選択します。

Windows 向けの OneUptime の既定は、Security イベントログから [セキュリティイベント](/docs/telemetry/security-events) が読み取るイベントだけを読み取ります。サインインとサインアウト、開始されたプロセス、アカウント、グループ、サービス、スケジュールされたタスク、監査ポリシーの変更、ログの消去です。ドメインコントローラーからは、グループポリシー、信頼関係、パスワードポリシーの変更、ドメインのパスワードハッシュのコピー、解読されうる RC4 の Kerberos チケットも読み取ります。ネットワークログオンとサービスログオン、それ以外のすべての Kerberos チケットはドメインコントローラーやファイルサーバーのログの大半を占めますが、ホストに残ります。ログ全体を送るには、Windows の既定から設定を作成し、その `windows_event_log/security` レシーバーで `channel: Security` を `query` と `operators` の代わりに置きます。レシーバーはチャネルかクエリのどちらか一方しか受け付けず、両方は指定できません。

ドメインコントローラーからは、Windows 向けの OneUptime の既定は Directory Service、DFS Replication、DNS Server のイベントログのエラーと警告も送信します。それぞれのログ名とイベント ID は属性 `winlog.channel` と `winlog.event_id` に入ります。ディレクトリの 5 つの数値も送信します。LDAP セッション、1 秒あたりのバインドと検索、最後に成功したバインドの所要時間、待機中のレプリケーション操作です。ほかの Windows ホストは、この 3 つのログのうち自身にあるもの (DNS サーバーのログなど) を送信します。どれもないホストが追加で送信するものはなく、コレクターのログは起動時に見つからなかったものを示します。自分で作成したコレクター設定はそのまま変わりません。これらを加えるには、Windows の既定の **設定を表示** から 4 つのレシーバーをコピーし、設定のパイプラインにその名前を書きます。[Active Directory](/docs/telemetry/active-directory) のガイドでは、これらをダッシュボード、アラート、セキュリティルールにします。

### バージョンと元に戻す

設定の **バージョン** タブには、保存したすべての変更が新しい順に、保存した人と日時とともに残ります。**表示** でバージョンを読み、**元に戻す** でホストに再送できます。再送したバージョンは、どれを戻したかを記した新しいバージョンとして保存されるため、一覧を見れば各ホストに何が送られたかが常にわかります。

### 1 台のホスト用に設定を選ぶ

ホストの **コレクター** ページで **設定を変更** を選択し、そのホストだけの設定を選びます。ホストのシステム向けの設定と、任意のシステム向けの設定が表示されます。自動を選ぶとホストは一覧の順序に戻ります。選択した設定が削除されたホストは、自動的に一覧の順序に戻ります。

### 設定が起動しないとき

スーパーバイザーは新しい設定に切り替える前にコレクターでその設定を確認し、起動しない場合は最後に動作した設定に戻ります。その間もホストは送信を続けます。ホストの **コレクター** ページには **設定に失敗** と、コレクターが読み取りを許されていないログファイルなどのコレクターが示す理由が表示され、OneUptime は設定が変わるまでその設定をホストに再送しません。ホスト側で原因を解消したら、**再試行** を選択してもう一度送信します。

## 設定に許されること

OneUptime が送る設定は対象のすべてのホストで実行されるため、OneUptime は保存のたびに設定を確認し、ルールに反する設定を拒否します。

| ルール | 理由 |
| --- | --- |
| OneUptime の一覧にある receivers、processors、exporters、extensions、connectors のみ | ホストとその上のサービスを読み取るためのものです。プログラムを実行したり、クラウドやクラスターの認証情報を読み取ったりするコンポーネントは一覧にありません。 |
| データがホストから出るのは exporter `otlp_http` 経由で、宛先は `${env:ONEUPTIME_URL}/otlp`、ヘッダーは `x-oneuptime-token: ${env:ONEUPTIME_INGESTION_KEY}` のみ | 各ホストは、インストール時のキーを使ってこの OneUptime に送信します。キーを含む設定はありません。 |
| 使える `${...}` は `${env:NAME}` だけ | `${file:...}` や `${https:...}` は各ホストで読み取られ、転送される可能性があります。 |
| journald の `journalctl_path` のような、プログラムを実行したり読み取ったファイルを送信したりする設定は不可 | 設定にできるのはホストの読み取りまでです。 |

それでも、別のシステム向けの receiver や、そのホストに存在しないログファイルのように、ホストで実行できない設定になることはあります。各ホストのコレクターは切り替える前にそれを確認します。詳しくは [設定が起動しないとき](#設定が起動しないとき) を参照してください。

## ホストのコレクターを確認する

ホストを開き、その **コレクター** ページを表示します。コレクターの状態、実行中の設定と **この設定の理由**、実行中のバージョン、**最終レポート**、**コレクターのリリース** が表示されます。**ホスト上で** には、ホスト上のシェルから確認するためのコマンド (サービスが動作しているか、ログ、再起動) があります。

:::tabs
@tab Linux
```bash
sudo systemctl status oneuptime-collector
sudo journalctl -u oneuptime-collector -n 50
sudo systemctl restart oneuptime-collector
```
@tab macOS
```bash
sudo launchctl print system/com.oneuptime.collector
sudo tail -n 50 /usr/local/oneuptime-collector/log/collector.log
sudo launchctl kickstart -k system/com.oneuptime.collector
```
@tab Windows
```powershell
Get-Service oneuptime-collector
Get-WinEvent -FilterHashtable @{ LogName = 'Application'; ProviderName = 'oneuptime-collector' } -MaxEvents 50 | Format-List TimeCreated, Message
Restart-Service oneuptime-collector
```
:::

Linux では、コレクターは権限を持たないユーザー `oneuptime-collector` として動作し、ジャーナルと `/var/log` のログを読めるよう `systemd-journal` と `adm` のグループに属します。macOS では launchd デーモンと同様に root として、Windows ではすべてのイベントログと Windows サービスを読めるよう LocalSystem として動作します。

## 手動でセットアップしたホスト

[ホスト OpenTelemetry Collector](/docs/telemetry/host-otel-collector) のガイドに従って自分でコレクターをインストールしたホストは、これまでどおり送信を続け、OneUptime は設定を送りません。OneUptime に引き渡すには、ホストの **コレクター** ページを開きます。そこにあるコマンドには `--replace-existing` が付いており、手動でインストールしたコレクター (`otelcol-contrib` サービス) を停止して無効にするため、ホストが二重に送信することはありません。ホストの名前、履歴、ラベルはそのまま残ります。

## インストールオプション

これらを変更する場合や新しいリリースに移行する場合は、コマンドを再実行します。インストールしたものを置き換え、OneUptime 上のホストはそのまま保たれます。

| Linux と macOS | Windows | 内容 |
| --- | --- | --- |
| `--url URL` | `-Url URL` | OneUptime の場所。 |
| `--key KEY` | `-Key KEY` | プロジェクトのテレメトリ取り込みキー。 |
| `--host-name NAME` | `-HostName NAME` | このマシンが OneUptime のどのホストかを、そのホストの **ホスト名 (host.name)** で指定します。マシン自身の名前とは関係ありません。ホスト自身の **コレクター** ページのコマンドには、このオプションが入っています。 |
| `--label KEY=VALUE` | `-Label KEY=VALUE` | ホストにラベルを付けます。複数のラベルは繰り返して指定し、Windows ではカンマ区切りで列挙します。 |
| `--env NAME=VALUE` | `-EnvVar NAME=VALUE` | `${env:NAME}` を読む設定のために、コレクターに環境変数を渡します。 |
| `--version VERSION` | `-Version VERSION` | インストールするコレクターのリリース。既定は 0.167.0 です。 |
| `--download-url URL` | `-DownloadUrl URL` | GitHub と同じフォルダー構成のミラーからリリースをダウンロードします。 |
| `--proxy URL` | `-Proxy URL` | ダウンロードとコレクターのすべての通信を HTTP プロキシ経由にします。 |
| `--memory-limit MIB` | `-MemoryLimit MIB` | コレクターが使えるメモリの上限 (MiB)。既定は 1024、最小は 512 で、0 にすると無制限です。Linux では、これを超えるとコレクターが再起動されます。 |
| `--replace-existing` | `-ReplaceExisting` | 手動でインストールしたコレクターを停止して無効にします。 |
| `--uninstall` | `-Uninstall` | コレクターと、コマンドがインストールしたものをすべて削除します。 |

## アンインストール

:::tabs
@tab Linux
```bash
curl -fsSL https://oneuptime.com/docs/static/scripts/host-collector/install.sh | sudo sh -s -- --uninstall
```
@tab macOS
```bash
curl -fsSL https://oneuptime.com/docs/static/scripts/host-collector/install.sh | sudo sh -s -- --uninstall
```
@tab Windows
```powershell
& ([scriptblock]::Create((Invoke-RestMethod -Uri 'https://oneuptime.com/docs/static/scripts/host-collector/install.ps1'))) -Uninstall
```
:::

ホストは履歴とともに OneUptime に残ります。**ホスト** の一覧でアーカイブまたは削除してください。

## トラブルシューティング

:::details OneUptime がキーを拒否したとコマンドに表示される
HTTP `401`: キーが間違っているか、期限切れか、削除されています。HTTP `422`: キーが無効化されているか、ブラウザーキーか、1 つのサービスに固定されています。**ホストを追加** で有効なサーバーキーを選び、コマンドを再実行してください。ホスト上のキーが置き換わります。
:::

:::details OneUptime が見つからないとコマンドに表示される
HTTP `404`: コレクターが設定を要求するアドレス (OneUptime の URL の後に `/telemetry/opamp/v1` を付けたもの) が OneUptime に届いていません。`--url` (Windows では `-Url`) が OneUptime を開くときのアドレスで、後ろに何も付いていないことを確認してください。OneUptime の前に独自のプロキシやロードバランサーがある場合は、`/otlp` と同じように `/telemetry/opamp/v1` も OneUptime に転送させてください。コレクターは 30 秒ごとに要求し続けるため、アドレスが正しくなればすぐにホストが接続されます。
:::

:::details ホストが表示されない
ホストから HTTPS で OneUptime の URL に到達できることを確認し、[ホストのコレクターを確認する](#ホストのコレクターを確認する) にあるそのシステム用のコマンドでコレクターのログを確認してください。
:::

:::details ホストは接続するがデータが届かない
コレクターは OneUptime の URL の後に `/telemetry/opamp/v1` を付けたアドレスで接続しますが、データは OneUptime の URL の後に `/otlp` を付けたアドレスに送信します。ホストと OneUptime の間にプロキシ、ファイアウォール、ロードバランサーがある場合は、`/otlp` も通過させてください。送信できなかった内容はコレクターのログに記録されています。[ホストのコレクターを確認する](#ホストのコレクターを確認する) を参照してください。
:::

:::details ホストが設定の失敗を報告している
ホストの **コレクター** ページに、設定が起動しなかった理由が表示されます。ホストは最後に動作した設定を実行し続け、設定が変わるか **再試行** を選択すると、失敗した設定をもう一度受け取ります。
:::

:::details ホストに「報告なし」と表示される
OneUptime はホストのスーパーバイザーから 15 分以上連絡を受けていません。`oneuptime-collector` サービスが動作していること、ホストが引き続き OneUptime に到達できることを確認してください。
:::

:::details ホストの CPU、メモリ、ディスクにダッシュが表示される
OneUptime は古い値を表示するより、値を表示しないことを選びます。ホストが **報告なし** であるか、コレクターが `hostmetrics` を送っていません。自分で設定したコレクターには、`cpu`、`memory`、`filesystem` スクレイパーを持つ `hostmetrics` レシーバーが必要です。[ホスト用 OpenTelemetry コレクター](/docs/telemetry/host-otel-collector) のとおりに設定してください。
:::

## 次のステップ

:::cards
- [エージェントなしのホスト](/docs/telemetry/hosts-agentless): エージェントをインストールせずに、プローブから Linux、Windows、SNMP、ベアメタル BMC ホストを監視します。
- [ホスト OpenTelemetry Collector](/docs/telemetry/host-otel-collector): 代わりにコレクターを自分でインストールし、設定を書きます。
- [ホストモニター](/docs/monitor/host-monitor): ホストが報告する内容でアラートを出します。
- [取り込みキー](/docs/telemetry/ingestion-keys): ホストが送信に使うキーを作成、制限、ローテーションします。
- [Kubernetes Agent](/docs/telemetry/kubernetes-agent): クラスターのノードとワークロードを監視します。
- [Android エージェント](/docs/telemetry/android-agent): デバイス管理ツールを通じて Android キオスク、POS 端末、ハンディ端末を監視します。
:::
