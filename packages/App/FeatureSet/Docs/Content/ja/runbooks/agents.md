# Runner

**Runbook エージェント** （ダッシュボードでの名前は **Runner** ）は、Runbook の JavaScript、Bash、SSH、kubectl のステップを **自社インフラで** 実行する、小さなセルフホストのプロセスです。OneUptime Worker がスクリプトを実行することはありません。Worker はスクリプトをキューに入れ、ステップの作成者が選んだ Runner が各ジョブを取得して実行し、結果を返します。このページは Runner をインストールして運用する人のためのものです。 Runner を選ばないステップは、設定していれば [プロジェクトのデフォルト Runner](#プロジェクトのデフォルト-runner) で実行されます。設定していなければ、JavaScript のステップは [グローバル Runner](#グローバル-runner) で実行されます。これは OneUptime がすべてのプロジェクトのために動かす Runner です。

:::cards
- [Runner をインストールする](#runner-をインストールする): ダッシュボードから接続済みのコンテナまで 5 ステップ。
- [ステップに Runner を指定する](#ステップに-runner-を指定する): ステップを、それを実行する Runner に結び付けます。
- [プロジェクトのデフォルト Runner](#プロジェクトのデフォルト-runner): Runner を選ばないステップとコードリポジトリが実行される Runner です。
- [グローバル Runner](#グローバル-runner): OneUptime がすべてのプロジェクトのために動かす Runner と、それが実行するものです。
- [タイムアウト](#タイムアウト): 取得のタイムアウトと実行タイムアウト、その関係。
- [環境変数](#環境変数): コンテナが起動時に読むもの。
:::

## 仕組み

```mermaid title="Runner と OneUptime の間でネットワークを通るもの"
flowchart TB
    subgraph cloud["OneUptime"]
        direction LR
        worker["Worker がステップをキューに追加"]
        ingest["Runner API"]
    end
    subgraph yours["自社インフラ"]
        direction LR
        runner["Runner コンテナ"]
        targets["ホスト、クラスター、内部サービス"]
    end
    worker --> ingest
    runner -->|"送信 HTTPS、Runner の ID とキー"| ingest
    ingest -->|"取得したジョブとそのシークレット"| runner
    runner -->|"スクリプト、SSH、Kubernetes API"| targets
```

1. OneUptime で Runner を作成します。OneUptime がその ID と秘密キーを生成します。
2. 自社インフラのホストで、その ID、キー、OneUptime の URL を指定して Runner コンテナを実行します。
3. Runner は 5 秒ごとに OneUptime に作業を問い合わせ、60 秒ごとに稼働中であることを報告します。
4. JavaScript、Bash、SSH、kubectl のステップを書くときに、ステップの **その他の項目** にあるドロップダウンから Runner を選びます。ステップはその Runner に結び付けられます。 Runner を選ばないステップは、設定していればプロジェクトのデフォルト Runner で実行され、設定していなければ JavaScript のステップは **グローバル Runner** で実行されます。
5. ステップが実行されると、Worker は `targetAgentId` をその Runner にしたジョブをキューに入れます。それを取得できるのはその Runner だけです。
6. Runner はジョブをローカルで実行し（Bash と kubectl は `bash -c <script>`、JavaScript は `isolated-vm` サンドボックス、SSH はマシン上で bash でスクリプトを実行する SSH 接続）、結果を記録して、その中のステップのシークレットを隠してから返します。Worker はその結果で Runbook を再開します。

Runner に必要なのは、OneUptime インスタンスへの **送信 HTTPS** だけです。受信接続は受け付けません。

Runner が持っているのは自身の ID とキーだけです。それ以外はすべて、取得したジョブとともに受け取ります。指定された [Runbook の変数](/docs/runbooks/variables) が埋め込まれたスクリプトと、SSH ステップの鍵またはパスワード、または kubectl ステップの kubeconfig です。シークレットは、そのシークレットが許可している場合にだけ受け取ります。そのため、Runner のキーを持つ人は誰でもその Runner として振る舞えます。キーは、その Runner が使えるシークレットと同じように扱ってください。

## スクリプトを Runner で実行する理由

OneUptime Worker でスクリプトを実行することには 2 つの問題がありました。

- **信頼境界。** Runbook を書ける人なら誰でも、Worker が到達できるすべてにアクセスできる状態で Worker 上でコードを実行できました。
- **到達範囲。** 役に立つステップのほとんどは、OneUptime ではなく _自社の_ インフラに対して働きます（「このサービスを再起動する」「社内データベースでレコードを調べる」）。

Runner を使うと、これらのステップは自分が管理するホストで実行され、そのホストに何を許可するかを自分で決められます。HTTP リクエストと AI のステップは自社ネットワークのものを必要としないため、引き続き Worker で実行されます。

## グローバル Runner

グローバル Runner は、OneUptime がすべてのプロジェクトのために動かす Runner です。自社の Runner を選ばない JavaScript のステップは、プロジェクトに [デフォルト Runner](#プロジェクトのデフォルト-runner) がない限りそのいずれかで実行されるため、何もインストールしないうちからステップを書けます。 **Runbook → Runner** では、自社の Runner の上にある **グローバル Runner** にそれらが一覧表示され、JavaScript のステップの **Runner** ドロップダウンには最初に、またはプロジェクトのデフォルト Runner のすぐ後に **グローバル Runner** が表示されます。 Bash、SSH、kubectl のステップのドロップダウンでは、最後にグレー表示で **JavaScript ステップのみを実行します。** と表示されます。これらのステップは、すべてのプロジェクトが共有する Runner ではなく、ネットワーク内にある自社の Runner で実行されます。

| | グローバル Runner | 自社の Runner |
| --- | --- | --- |
| 実行するステップ | JavaScript | JavaScript、Bash、SSH、kubectl |
| ステップがアクセスできる先 | 公開インターネットのアドレス | そのホストがアクセスできる先 |
| ステップの最長実行時間 | 5 分 | 1 時間 |
| シークレット変数 | グローバル Runner に使用を許可したもの | その Runner を指定しているもの |
| OneUptime AI の Bash コマンド | 実行しない | その Runner を選んだ AI ルールのもの |
| OneUptime AI のコード修正 | ビルドもテストもせずにレビュー用に作成する | プルリクエストを作成する前にビルドしてテストする |

グローバル Runner は多くのプロジェクトのステップを実行するため、各ステップは他のすべてのステップから切り離されています。

- 各ステップは、そのステップのために作られて終了後に破棄される専用の `isolated-vm` サンドボックスで実行されます。ファイルもプロセスも環境変数もなく、あるステップから次のステップへ何も残りません。サンドボックス自体も、そのステップのためだけに起動される専用のプロセスで、専用のユーザーとして実行されます。このプロセスは Runner のキー、設定、ファイルを一切持たず、ステップとともに終了します。 また、ステップのプロセスには自分のネットワークがなく、ソケットを一切開けないため、サンドボックスから抜け出したコードも単独では何にも到達しません。あなたのクラスター、Docker Compose のネットワーク、Kubernetes API、クラウドのメタデータエンドポイントのいずれにもです。Runner が同じチェックを通してステップの HTTP リクエストを代わりに行います。これは Docker Compose でも Kubernetes でも、OpenShift の制限付きセキュリティコンテキストを含め、追加の capability なしで成り立ちます。
- HTTP リクエストが届くのは公開インターネットのアドレスだけで、プライベート、ループバック、リンクローカルのアドレスやクラウドのメタデータエンドポイントには決して届きません。そのため、グローバル Runner が自社のネットワークに届くことはありません。
- シークレット変数を受け取るのは、その変数の **グローバル Runner が使用できる** スイッチがオンの場合だけで、しかも変数自身のプロジェクトのステップに限られます。
- 1 つのプロジェクトがグローバル Runner で同時に実行するステップは最大 3 つなので、1 つのプロジェクトがグローバル Runner を占有することはありません。

グローバル Runner は、 **グローバル Runner** で作業するすべてのコードリポジトリで、OneUptime AI のコード修正も担当します。各修正を書いてそのブランチをプッシュし、プルリクエストは OneUptime が作成しますが、コマンドは一切実行せず、リポジトリのセットアップ、ビルド、テストのコマンドも実行しないため、プルリクエストには検証がスキップされたと記載されます。Git サーバーへは HTTPS でインターネット上のものにだけアクセスします。ただしセルフホストの OneUptime では、サーバー自身がアクセスできるプライベートな Git サーバーにもアクセスできます。引き受けた修正のためだけに動作し、リポジトリのトークンは、そこで修正に取り組んでいる間だけ受け取ります。GitHub リポジトリのトークンは、その 1 つのリポジトリにだけアクセスしてプッシュでき、プルリクエストは作成できません。GitLab リポジトリのトークンは、GitLab が OneUptime にその作成を許可する場合、その修正のためだけに作成されるプロジェクトアクセストークンで、その 1 つのプロジェクトにだけアクセスでき、プッシュはできても API は呼び出せず、遅くとも UTC で翌日の終わりまでに自動的に失効します。どちらも修正が終わると取り消されます。

14.0.94 より古いグローバル Runner や、 `ONEUPTIME_RUNNER_ENABLE_CODE_FIXES=false` で起動したグローバル Runner はコード修正を受け付けず、OneUptime もコード修正の対象として数えません。その場合、 **グローバル Runner** で作業するリポジトリには、オンラインのグローバル Runner はどれも AI のコード修正を受け付けないと表示され、Admin Dashboard の **グローバル Runner** ページでは、その Runner のステータスの下に理由が表示されます。

マスター管理者は、グローバル Runner をコード修正から完全に外せます。Admin Dashboard の **グローバル Runner** ページの **その他の項目** にあるスイッチ **AI のコード修正を実行** は、既定でオンです。オフにすると、OneUptime はその Runner にコード修正を渡さず、どのリポジトリのトークンも渡さないため、JavaScript ステップだけを実行します。OneUptime Cloud では、グローバル Runner が作業するのは GitHub と GitLab のリポジトリだけで、修正ごとに作成されるトークンを使います。Forgejo、Gitea、Git のリポジトリには接続自身のトークンでアクセスするため、そのコード修正はお使いの Runner で実行されます。GitLab が OneUptime にそのトークンの作成を許可しない GitLab リポジトリの修正も同様です。GitLab がそのトークンを作成するのは、Maintainer ロールと `api` スコープを持つユーザーのトークンに対してだけで、セルフマネージドの GitLab か GitLab.com の Premium または Ultimate に限られます。 複数のテナントにサービスを提供し、そのコードを分離して保つ必要があるセルフホストのインストールでは、`GLOBAL_RUNNERS_CODE_FIX_GITHUB_ONLY=true` で同じルールを有効にできます。単一テナントのインストールは変わりません。

自社のネットワークにアクセスする必要があるステップや、自分で管理するホストで実行したいステップには、自社の Runner を選んでください。すべてのステップを自社の Runner で実行するには、 **Runbook → Runner** の下部にある **グローバル Runner を使用** をオフにします。すると Runner を選ばない JavaScript のステップは、プロジェクトのデフォルト Runner で実行されるか、デフォルトがなければ、自社の Runner を選ぶまで、その旨を示して失敗します。自社の Runner を選んだステップは、どちらの場合もその Runner を使い続けます。コードの設定で Runner を選んでいないコードリポジトリも、プロジェクトのデフォルト Runner で作業し、デフォルトがなければグローバル Runner で作業します。このスイッチがオフの間は自社の Runner が必要です。[コード](/docs/ai/ai-agent#リポジトリの-runner-を選ぶ) を参照してください。

### グローバル Runner の提供元

OneUptime Cloud では OneUptime がグローバル Runner を動かします。セルフホストのインストールは、自身のグローバルプローブを動かすのと同じように、既定で自身のグローバル Runner を 1 つ動かします。Docker Compose の `global-runner` サービスと、Helm チャートの `globalRunner` デプロイメントです。これは専用のキー `GLOBAL_RUNNER_KEY` を持ち、サーバーのそれ以外のものは何も持ちません。

マスター管理者は、他のホストからステップとコード修正を実行するためにグローバル Runner を追加できます。Admin Dashboard で **設定** 、 **グローバル Runner** の順に開いて作成し、その **ID とキーを表示** が示すコマンドを、インターネットにアクセスできるホストで実行します。そのコンテナの既定値はそのままにしてください。`no-new-privileges` 付きで、または `SETUID` と `SETGID` のケーパビリティなしで起動したコンテナは、各ステップを専用のユーザーとして実行できないため、ステップは Runner 自身のユーザーとして（それでも各ステップは専用のプロセスで）実行され、ログにその旨が出ます。

同梱のグローバル Runner をオフにするには、Docker Compose の `config.env` で `GLOBAL_RUNNER_REPLICAS=0` を設定するか、Helm チャートで `globalRunner.enabled` を `false` にします。グローバル Runner がまったくない場合、 **Runbook → Runner** には自社の Runner だけが表示され、各 JavaScript のステップと各コードリポジトリはそのいずれかを選びます。

### When a global Runner stops heartbeating

A global Runner has no owners to tell, so OneUptime tells the master admins when one stops heartbeating:

- **OneUptime Health**, in the Admin Dashboard, names each global Runner that has not heartbeated for 5 minutes, and since when. While no other global Runner heartbeats, it is something to fix, since runbook steps that use global Runners wait and then fail. It is gone as soon as the Runner heartbeats again.
- The **Outage Notifications** say when a global Runner goes offline, and once more when none is, as they do when email or the global probes stop. See [Be told when email or the probes stop](/docs/emails/email-providers#be-told-when-email-or-the-probes-stop).
- The checklist at `/admin/setup` says whether a global Runner heartbeats, while there is one.

A global Runner that never heartbeated is not said to be offline, since nobody has started it yet, and the minutes OneUptime itself was down are not counted. While Runbooks and Code are both switched off on the server, nothing is said of global Runners.

To bring one back, start its container again on its host, and read its log for the reason. For the install's own, check the `global-runner` service in Docker Compose, or the `globalRunner` deployment in the Helm chart. Delete a global Runner you added that is gone for good on the **Global Runners** page.

The **Global Runners** page also says each one's release under its status, and when it is older than the server's: pull its image again and restart it.

## 始める前に

- 自社インフラ内の **Docker が動くホスト** 。HTTPS で OneUptime の URL に到達でき、ステップが操作するシステムにも到達できる必要があります。
- **Runner を作成できるロール。** プロジェクト所有者、プロジェクト管理者、プロジェクトメンバー、Runbook 管理者が作成できます。セットアップコマンドに含まれる Runner のキーを見られるのは、プロジェクト所有者、プロジェクト管理者、Runbook 管理者だけです。Runner のキーを選べるのもこれらのロールだけです。ほかの人が作成した Runner には OneUptime が生成したキーが付き、作成してもその人にキーは表示されません。

## Runner をインストールする

### 1. エージェントのレコードを作成する

**Runbook → Runner** に移動して、新しいエージェントを作成します。 **Runnerを作成** をクリックし、1 ページにまとまった項目を入力します。

| 項目 | 場所 | メモ |
| --- | --- | --- |
| **名前** | ページ上 | わかりやすい名前で、通常は動作場所と到達できる範囲を表します（例: `prod-eu-west-1`）。ステップを書くときに選ぶのはこの名前です。 |
| **説明** | ページ上 | 任意。このホストが何に到達できるかを 1 文で。 |
| **Runbook を実行** | **その他の項目** の中 | 既定でオン。この Runner が Runbook のステップを取得できるようにします。 |
| **ラベル** | **その他の項目** の中 | 任意。 |

Runner は機能の変更を次のハートビートで取り込むため、再起動は不要です。AI は機能ではありません。コードリポジトリが、コードの設定で AI がそこで作業する Runner を選び、Runner のページにはそれを選んでいるリポジトリが一覧表示されます。AI ルールは OneUptime AI がコマンドを実行する Runner を選びます。そこで Runner を選ぶことで、OneUptime AI のコマンドがその Runner で実行できるようになります。Runner のページには、それを選んでいる AI ルールも一覧表示されます。

### 2. インストールコマンドをコピーする

Runner の行で **セットアップ手順を表示** をクリックします。 **Runner のセットアップ** ダイアログに、この Runner の ID とキーがすでに含まれた `docker run` コマンドが表示されます。同じコマンドは、Runner 自身のページの **セットアップ手順** にもあります。

キーを読めるのはプロジェクト所有者、プロジェクト管理者、Runbook 管理者だけです。それ以外の人には、コマンドの代わりに「この Runner のキーを表示する権限がありません」と表示されます。

### 3. 自社インフラのホストで実行する

次のことができる自社環境のホストでコマンドを実行します。

- HTTPS で OneUptime インスタンスに到達できる。
- ステップに必要なこと（SSH でほかのホストに到達する、クラスターの API サーバーを呼び出す、データベースと通信するなど）ができる。

```bash
docker run --name oneuptime-runner --restart unless-stopped \
  -e ONEUPTIME_RUNNER_ID=<runner-id> \
  -e ONEUPTIME_RUNNER_KEY=<runner-key> \
  -e ONEUPTIME_URL=https://oneuptime.yourdomain.com \
  -d oneuptime/runner:release
```

各 OneUptime は、自分のリリースのインストールスクリプトを配布します。以下のコマンドは `https://oneuptime.com` からダウンロードするので、セルフホストの OneUptime ではこのアドレスを自分の URL に置き換えてください。インストールスクリプトはまず `install.sh` として保存されるので、実行する前に内容を読めます。

```bash
curl -fsSL https://oneuptime.com/install/runner -o install.sh
ONEUPTIME_URL=https://oneuptime.yourdomain.com \
  ONEUPTIME_RUNNER_ID=<runner-id> \
  ONEUPTIME_RUNNER_KEY=<runner-key> \
  bash install.sh
```

### 4. エージェントが接続されたことを確認する

**Runbook → Runner** に戻ります。コンテナの起動から 1 分以内に、Runner の **ステータス** が **接続済み** になり、 **最終確認** が新しくなるはずです。Runner 自身のページでは、 **Runner のステータス** カードに **Runner のバージョン** と **ホスト** が表示されます。 **未接続** や **切断済み** のままの場合は、[トラブルシューティング](#トラブルシューティング) を参照してください。

### 5. エージェントを最新に保つ

エージェントが OneUptime より古いバージョンで動いていると、そのページの **Runner のバージョン** の横に警告マークが表示されます。それを選ぶとアップグレード方法が表示されます。新しいイメージを取得してコンテナを削除し、ステップ 2 のインストールコマンドを再実行します。Kubernetes エージェントのチャートがインストールしたエージェントは、代わりにチャートでアップグレードします。

```bash
docker pull oneuptime/runner:release
docker rm -f oneuptime-runner
```

## ステップに Runner を指定する

:::steps
### Runner で実行するステップを追加する

Runbook の **ステップ** に、JavaScript、Bash、SSH、kubectl のいずれかのステップを追加します。

### Runner を選ぶ

ステップの **その他の項目** を開きます。その **Runner** ドロップダウンには、プロジェクト内のすべての Runner と、それぞれが接続されているかどうかが表示され、折りたたまれた行にはステップを実行する Runner が表示されます。プロジェクトにまだ Runner がない場合は、ステップがその旨を表示し、 **Runbook › Runner** を案内します。最初の選択肢は、Runner を選ばないステップが実行される場所です。 **プロジェクトのデフォルト** の印が付いた [プロジェクトのデフォルト Runner](#プロジェクトのデフォルト-runner) か、それがなければ JavaScript のステップでは **グローバル Runner** です。

### ステップを保存する

**ステップを保存** をクリックします。実行がそのステップに達すると、Worker はその Runner の ID 宛てにジョブをキューに入れ、それを取得できるのはその Runner だけです。 **グローバル Runner** のステップは、空いているグローバル Runner を待ちます。
:::

Bash は `bash -c` で実行されます。JavaScript は Runner 上の `isolated-vm` サンドボックスで、ファイルシステムやプロセスにアクセスせずに実行されます。`axios` で公開の HTTP API を呼び出せますが、プライベートネットワーク上のアドレスは呼び出せません。SSH と kubectl のステップはシークレットの [Runbook の変数](/docs/runbooks/variables) でサインインし、その変数の **使用できる Runner** にはステップの Runner が含まれている必要があります。

Runner が複数必要ですか？ それぞれを作成し、各ステップに適切な Runner を指定します。冗長性のためには、追加の Runner を動かしてステップを分散するか、ステップがもう一方の Runner を指す予備の Runbook を用意します。

## プロジェクトのデフォルト Runner

プロジェクトでは、Twilio の設定の 1 つをデフォルトにするのと同じように、自社の Runner の 1 つをデフォルトにできます。すると、Runner を選ばない Runbook のステップはすべてその Runner で実行されます。Bash、SSH、kubectl のステップも、デフォルトがなければグローバル Runner で実行される JavaScript のステップもです。コードの設定で Runner を選んでいないコードリポジトリの AI も、その Runner で作業します。

Runner をデフォルトにするには、 **Runbook → Runner** を開き、その Runner の行の **⋯** メニューを開いて **プロジェクトのデフォルトに設定** をクリックし、 **プロジェクトのデフォルトにする** で確定します。または Runner を開き、その **プロジェクトのデフォルト** カードで **プロジェクトのデフォルトとして使用** をオンにします。一覧ではデフォルトの名前の横に **プロジェクトのデフォルト** と表示され、ステップの **Runner** ドロップダウンでも最初の選択肢に同じ表示が付きます。デフォルトの Runner はプロジェクトに 1 つだけです。別の Runner をデフォルトにすると置き換わります。同じメニューの **プロジェクトのデフォルトとしての使用をやめる** か、Runner のページのスイッチで使用をやめられます。

Runner を選ばないステップが実行される場所:

| プロジェクト | JavaScript のステップ | Bash、SSH、kubectl のステップ |
| --- | --- | --- |
| デフォルト Runner がある | デフォルト Runner | デフォルト Runner |
| デフォルトがなく、グローバル Runner を使用している | グローバル Runner | どこでも実行されず、Runner がないことを示して失敗します |
| デフォルトがなく、グローバル Runner を使用していない | どこでも実行されず、その旨を示して失敗します | どこでも実行されず、Runner がないことを示して失敗します |

Runner を選んだステップは、デフォルトが何であってもその Runner を使い続けます。また JavaScript のステップは引き続き自分で **グローバル Runner** を選べます。デフォルトを設定しても、保存済みのステップは変わりません。

デフォルトにできるのは、Runbook のステップを実行するプロジェクト自身の Runner だけです。グローバル Runner、Kubernetes エージェントがインストールしたクラスター内の Runner、 **Runbook を実行** がオフの Runner はデフォルトにできません。Runner がデフォルトである間は、その **Runbook を実行** はオンのままです。デフォルトが接続されていないときはステップのドロップダウンにその旨が表示され、そのステップは、ほかの Runner と同じように取得のタイムアウトまでその Runner を待ちます。

Runner を選ばない Runbook のステップとコードリポジトリはデフォルトを使い、別の Runner がデフォルトになるとそちらに移ります。AI ルールは自分の Runner を選び、新しいルールはデフォルトで始まります。

## 運用メモ

### タイムアウト

Runner で実行されるすべてのステップに、2 つのタイムアウトが適用されます。

| タイムアウト | 既定値 | 制御する内容 |
| --- | --- | --- |
| **取得のタイムアウト** | 2 分 | Worker が、選んだ Runner によるジョブの取得を待つ時間です。Runner が時間内に取得しないと、ステップはタイムアウトで失敗し、Runbook は続行します（ **失敗時に続行** によっては停止します）。 |
| **実行タイムアウト** | 30 秒 | Runner がステップを停止するまで実行させる時間です。Bash には `SIGKILL` が送られ、JavaScript のサンドボックスは破棄されます。 |

どちらもステップごとに設定できます。 **Runbook › 対象の Runbook › ステップ** を開き、ステップを展開して、 **その他の項目** で **実行タイムアウト** と **取得のタイムアウト** （秒）を指定します。既定値を使うには空のままにします。どちらも 1 秒から 1 時間まで指定でき、範囲外の値はステップの実行時に範囲内に収められます。

Worker の待機時間の合計は `claim timeout + execution timeout + a few seconds` です。ステップに合った値を選んでください。

取得のタイムアウトを短くするときに覚えておくことが 2 つあります。

- Runner はポーリングの周期（`ONEUPTIME_RUNNER_POLL_INTERVAL_MS`、既定では 5 秒）で作業を問い合わせます。1 周期より短い取得のタイムアウトは、まったく正常な Runner がジョブを見る前に期限切れになることがあり、その場合はオフラインの Runner と同じメッセージでステップが失敗します。
- Runner は既定で一度に 1 つのジョブを実行します（`ONEUPTIME_RUNNER_CONCURRENCY`）。長いステップがそれを占有している間、同じ Runner を指すほかのステップは、それぞれの取得のタイムアウトが切れるまで待ちます。実行タイムアウトを数分に引き上げる場合は、その Runner を共有するステップの取得のタイムアウトも同じように引き上げるか、別の Runner を割り当ててください。

### リースとハートビート

```mermaid title="OneUptime と Runner の間のジョブ"
sequenceDiagram
    participant O as OneUptime
    participant R as Runner
    O->>O: この Runner 宛てのジョブをキューに追加
    R->>O: 次のジョブを取得
    O-->>R: 30 秒のリース付きのジョブ
    loop 実行中は 10 秒ごと
        R->>O: リースを更新
    end
    R->>O: 結果を送信
    O->>O: 出力を記録して実行を続行
```

Runner はジョブを取得すると、短いリース（既定では 30 秒）を受け取ります。ステップの実行中、Runner は 10 秒ごとにリースを更新します。スクリプトの途中で Runner が停止したりネットワークを失ったりするとリースが期限切れになり、Worker はいつまでも待つ代わりにジョブを `TimedOut` にします。

リースが期限切れになっても Bash のサブプロセスは自動ではキャンセル **されません** （JavaScript のサンドボックスも、終わるなら最後まで実行されます）。ただし Worker はそれを待つのをやめ、別の取得が引き継いだ後は Runner は結果を送信できません。ちょうど 1 回だけ実行されることが重要なら、スクリプトは安全に再実行できるように設計してください。

### ステップの途中で OneUptime Worker が再起動した場合

Runbook の実行は最初から最後まで 1 つの Worker で動くため、デプロイやクラッシュによってステップの途中で中断されることがあります。その後に何が起きるかは、実行が再び取得されるかどうかで決まります。

- **再開される場合。** 実行を取得した Worker は、ステップがすでに作成したジョブを見つけて **それに再接続します** 。Runner にスクリプトのコピーをもう 1 つ送る代わりに、そのジョブを待ちます。Runner がすでに終えていれば、記録された結果がそのまま使われます。ステップが Runner に送られるのは、1 回の実行につき最大 1 回です。
- **再開されない場合。** 実行が再び取得されなければ、現在のステップの取得と実行の時間枠を過ぎたときにクリーンアップが `Failed` にし、そのステップの名前を含むメッセージを残します。実行が `Running` のまま止まることはありません。

わからないのは、Worker が消える前にスクリプトがどこまで進んだかだけです。実行中だったステップは、部分的に実行された可能性があるという注記付きで失敗として報告されます。Runbook を再実行する前に、対象のシステムを確認してください。

### オンラインのエージェントがない

ステップの実行時に選んだ Runner がオフラインだと、ジョブは取得のタイムアウトが過ぎるまで `Pending` で待ち、その後ステップは「No runbook agent picked up this step before the wait window expired.」で失敗します。本番で Runbook を実行する前に、 **Runner** ページで対応範囲を確認してください。 グローバル Runner のステップは、代わりに「No global Runner picked up this step before the wait window expired.」で失敗します。

So you hear of it before a runbook does, a Runner's owners, on its page, are told once when it goes offline, after 5 minutes without a heartbeat, and once when it is back. A Runner with no owners tells the Project Owners. Each person chooses how they hear of it with **Runner status changed**, under **User Settings → Notification Settings**: it starts on by email.

### 出力の上限

stdout と stderr は合わせてステップごとに **50 KB** までです。それより長い出力はマーカー付きで切り詰められます。完全なログが必要な場合は、スクリプトからログストアやオブジェクトストアに書き込み、`echo` で URL を出力します。

### キャンセル

実行ページまたは API から Runbook の実行をキャンセルすると、`Pending`、`Claimed`、`Running` のジョブはすべてすぐに `Cancelled` になります。すでにスクリプトを実行中の Runner は作業を最後まで行いますが、サーバーは結果を受け付けず、Runbook の後続のステップは送られません。

### 同時実行

各 Runner は既定で一度に 1 つのジョブを実行します。増やすにはコンテナで `ONEUPTIME_RUNNER_CONCURRENCY` を設定しますが、Runner はそのホストで動くほかのすべてとホストを共有することに注意してください。

## 環境変数

Runner は起動時に次の変数を読みます。

| 変数 | 必須 | 既定値 | メモ |
| --- | --- | --- | --- |
| `ONEUPTIME_URL` | はい | — | OneUptime インスタンスのベース URL です（例: `https://oneuptime.yourdomain.com`）。 |
| `ONEUPTIME_RUNNER_ID` | はい | — | セットアップコマンドに含まれる Runner の ID です。 |
| `ONEUPTIME_RUNNER_KEY` | はい | — | セットアップコマンドに含まれる Runner の秘密キーです。 |
| `ONEUPTIME_RUNNER_POLL_INTERVAL_MS` | いいえ | `5000` | Runner が新しいジョブを問い合わせる間隔です。`1000` 未満の値は既定値に戻ります。 |
| `ONEUPTIME_RUNNER_HEARTBEAT_INTERVAL_MS` | いいえ | `60000` | Runner が稼働中であることを報告する間隔です。`5000` 未満の値は既定値に戻ります。 |
| `ONEUPTIME_RUNNER_JOB_HEARTBEAT_INTERVAL_MS` | いいえ | `10000` | Runner が実行中のジョブのリースを更新する間隔です。`1000` 未満の値は既定値に戻ります。 |
| `ONEUPTIME_RUNNER_CONCURRENCY` | いいえ | `1` | この Runner での同時ジョブの最大数です。 |
| `ONEUPTIME_RUNNER_ENABLE_RUNBOOKS` | いいえ | — | `false` にすると、ダッシュボードの設定にかかわらず、この Runner は Runbook のステップの取得をやめます。この変数は機能をオフにすることしかできません。 |
| `ONEUPTIME_RUNNER_ENABLE_CODE_FIXES` | いいえ | — | `false` にすると、この Runner を選んでいるコードリポジトリについても、この Runner は AI によるコード修正の取得をやめます。その場合、リポジトリにはこの Runner がコード修正を受け付けないと表示されます。 |
| `ONEUPTIME_RUNNER_ENABLE_AI_COMMANDS` | いいえ | — | `false` にすると、ダッシュボードの設定にかかわらず、この Runner は AI 修復コマンドの実行をやめます。 |

## エージェントのキーをローテーションする

キーが漏洩したらリセットします。古いキーはすぐに使えなくなります。

:::steps
### キーをリセットする

**Runbook → Runner** から Runner を開き、 **Runner のキーをリセット** をクリックして確認します。新しいキーを受け取るまで、Runner は接続できなくなります。

### 新しいキーでコンテナを実行する

Runner の **セットアップ手順** から新しいコマンドをコピーし、古いコンテナを削除して、同じホストで新しいコマンドを実行します。

```bash
docker rm -f oneuptime-runner
```

### 再接続を確認する

**Runbook → Runner** で、Runner の **ステータス** が 1 分以内に **接続済み** に戻ります。
:::

## 権限

エージェントの管理は、既存の Runbooks 権限グループにあります。

- `CreateRunner`、`EditRunner`、`DeleteRunner`、`ReadRunner` — エージェントのレコードを管理します。
- `RunbookAdmin`、`RunbookMember`、`RunbookViewer`（ロール） — `RunbookAdmin` は Runbook、そのルール、それを実行する Runner を構築し、Runbook を実行します。`RunbookMember` は Runbook とその実行を開いて Runbook を実行します（実行を開始し、ステップを完了またはスキップし、実行をキャンセルします）が、Runbook や Runner の作成、変更、削除はしません。`RunbookViewer` は Runbook とその実行を読むだけで、何も実行しません。`RunbookAdmin` は上記の詳細な権限をすべてまとめたものです。
- グローバル Runner はどのプロジェクトにも属しません。追加、変更、削除できるのは、Admin Dashboard を使うマスター管理者だけです。プロジェクトの Runner を読めるユーザーなら誰でもグローバル Runner を見ることができ、 **グローバル Runner を使用** をオフにするにはプロジェクトを編集する権限が必要です。

Runbook をトリガーする（つまりステップを Runner に送る）には、Runbook を実行するロール（`ProjectOwner`、`ProjectAdmin`、`ProjectMember`、`RunbookAdmin`、`RunbookMember`）か `CreateRunbookExecution` が必要です。実行の完了、スキップ、キャンセルには `EditRunbookExecution` も使えます。ロールが実行できるのは、その範囲が届く Runbook だけです。

Runner のキーを読めるのは、プロジェクト所有者、プロジェクト管理者、Runbook 管理者だけです。

## エージェント向け API

参考までに、Runner は `/runner-ingest` の下にマウントされた次のエンドポイントを使います。統合前のパス `/runbook-agent-ingest` も、まだ再デプロイされていないエージェントのために引き続き提供されるため、サーバーをアップグレードしても壊れません。認証には、JSON 本文（`agentId` と `agentKey`）またはヘッダー `x-agent-id` と `x-agent-key` で Runner の ID とキーを使います。

| エンドポイント | 目的 |
| --- | --- |
| `POST /heartbeat` | 生存確認です。Runner の最終確認時刻、バージョン、ホスト情報を更新し、プロジェクトが与えた機能を返します。 |
| `POST /claim-next-job` | この Runner の ID 宛ての `Pending` のジョブのうち最も古いものをアトミックに取得します。することがなければ `{ job: null }` を返します。 グローバル Runner は代わりに、いずれかのグローバル Runner を待っている最も古いステップを取得します。 |
| `POST /job/:jobId/heartbeat` | ジョブのリースを更新します。リースが期限切れの場合やジョブが終了している場合は 404 を返します。 |
| `POST /job/:jobId/result` | 最終結果を送信します。リースがすでに移っている場合は無視されます。 |
| `POST /disconnect` | 正常なシャットダウン時にサインオフします。 |

手動で呼び出す必要はありません。Runner のコンテナが呼び出します。ここに記載しているのは、当社のエージェントが合わない制約がある場合に独自のエージェントを作れるようにするためです。

## トラブルシューティング

:::details Runner が未接続または切断済みのまま
- `docker logs oneuptime-runner` でコンテナのログを確認し、認証やネットワークのエラーを探します。
- たとえば `curl` で、ホストが OneUptime の URL に到達できることを確認します。
- ID とキーが空白なしでコピーされていること、`ONEUPTIME_URL` が OneUptime を開くときのアドレスであることを確認します。

**未接続** は、Runner が一度も報告していないことを意味します。 **切断済み** は、報告したことはあるものの、直近 5 分間は報告していないことを意味します。
:::

:::details ステップが「No runbook agent picked up this step before the wait window expired.」で失敗する
ステップの Runner が取得のタイムアウト内にジョブを取得しませんでした。Runner が **接続済み** であること、その Runner で **Runbook を実行** がオンになっていること、長いステップで占有されていないことを確認してください。`ONEUPTIME_RUNNER_CONCURRENCY` を引き上げない限り、Runner は一度に 1 つのジョブを実行します。ポーリング間隔より短い取得のタイムアウトも同じように失敗します。
:::

:::details ステップが「The runbook agent stopped responding while this step was running.」で失敗する
Runner はジョブを取得した後、リースの更新をやめました。クラッシュ、再起動、ネットワークの切断のいずれかです。Runner がオンラインであることを確認し、Runbook を再実行する前に対象のシステムを確認してください。
:::

:::details Runner のログに「No capability is enabled」と出る
この Runner ではすべての機能がオフになっています。OneUptime の Runner のページで **Runbook を実行** をオンにします。Runner は次のハートビートで変更を取り込みます。
:::

:::details Runner がシークレット変数を使えないためにステップが失敗する
ステップが、その Runner に使用を許可していないシークレット変数を指定しているため、Runner には渡されず、ステップは実行されませんでした。エラーにはシークレットと変えるべき点が示されます。 **Runbook → 設定 → グローバル変数** または Runbook の **設定 → 変数** で、 **使用できる Runner** にその Runner を追加するか、グローバル Runner 上のステップなら **グローバル Runner が使用できる** をオンにします。または、シークレットが許可している Runner を選びます。
:::

:::details Runner が古すぎるために kubectl のステップが失敗する
ステップは "This kubectl step runs a script, and this Runner is too old to run one, so it was not run." で失敗しました。kubectl スクリプトより古い Runner はスクリプトを実行できません。アップグレードで kubectl スクリプトに移された Kubernetes ステップは、スクリプトまたは kubeconfig を変更するまで、書かれたときのアクションとして引き続きその Runner で実行されます。[エージェントを最新に保つ](#5-エージェントを最新に保つ) のとおりに Runner を更新してから、Runbook をもう一度実行してください。
:::

## 次のステップ

:::cards
- [Runbook を作成する](/docs/runbooks/authoring): Runner で実行されるステップを書きます。
- [Runbook の変数](/docs/runbooks/variables): ステップが使う値とシークレット、そしてそれを受け取る Runner。
- [Runbook の設定と安全性](/docs/runbooks/configuration): 上限、権限、堅牢化。
:::
