# Matrix

OneUptime を任意の Matrix ホームサーバー（Synapse、Dendrite、Conduit）や Element、Tchap、BwMessenger などのソブリン Matrix エコシステムに接続します。インシデント、アラート、エピソード、定期メンテナンス、モニター、SLO、オンコール更新を Matrix ルームへ投稿し、非公開のインシデント用ウォールームを自動作成して担当者を招待し、ボットコマンドやリアクションを使って Matrix から直接インシデントに対応できます。

:::cards
- [Matrix を接続](#matrix-を接続): ホームサーバーでボットアカウントを作成し、プロジェクトを接続します。
- [自分のアカウントを接続](#自分の-matrix-アカウントを接続): Matrix ユーザー ID を連携して自分の権限でボットコマンドを実行します。
- [通知ルール](#通知ルール): 既存ルームへの投稿や、インシデントごとの専用ルーム自動作成を設定します。
- [ボットコマンドと Appservice](#ボットコマンドと-appservice): `!ack`、`!resolve`、`!note` や絵文字リアクション用に Synapse / Dendrite を設定します。
- [ネットワーク、内部 CA、E2EE](#ネットワーク内部-cae2ee): セルフホスト通信、カスタム CA の信頼設定、ルーム暗号化の指針。
:::

## 仕組み

```mermaid title="OneUptime のイベントから Matrix ルームへ"
flowchart TB
    event["インシデント、アラート、イベントが<br/>作成または変更される"] --> rules{"条件に一致する<br/>通知ルール"}
    rules -->|"それぞれに<br/>ルームを作成"| own["担当者を招待した<br/>非公開インシデントルーム"]
    rules -->|"既存ルームへ投稿"| existing["既存の Matrix ルーム"]
    own --> message["整形メッセージ<br/>/_matrix/client/v3 経由"]
    existing --> message
    message -->|"担当者が !ack、!resolve、<br/>!note で返信またはリアクション"| change["Appservice がそのユーザーとして<br/>OneUptime にイベントをプッシュ"]
```

2 つの接続で連携が機能します。

- **プロジェクト接続**, 一度だけ設定します。専用の Matrix ボットユーザー（例: `@oneuptime-bot:matrix.internal.gov`）で、そのアクセストークンは OneUptime サーバー上で保存時に暗号化されて保管されます。このボットが標準の Matrix Client-Server API（`/_matrix/client/v3`）経由でメッセージを投稿し、ウォールームを作成し、担当者を招待します。
- **個人アカウント接続**: 各担当者が、ダイレクトメッセージで届く 1 回限りの確認リンクから自分の Matrix ユーザー ID（`@alice:matrix.internal.gov`）を連携します。受信したコマンドとリアクションは、OneUptime におけるその担当者自身のプロジェクト権限で実行されます。

## 始める前に

- **プロジェクトを接続できるロール:** **プロジェクト所有者**、**プロジェクト管理者**、または **プロジェクトメンバー**。切断には **プロジェクト所有者** または **プロジェクト管理者** が必要です。
- **Matrix ホームサーバー** （Synapse、Dendrite、Conduit、またはマネージドの Element、Tchap、BwMessenger サーバー）で、専用のボットアカウントを作成してそのアクセストークンを取得できること。
- **非暗号化のインシデントルーム** （ボットが運用するインシデントルームに推奨）、またはホームサーバーのポリシーで全ルームに E2EE が義務付けられている場合は Pantalaimon などのローカル暗号化プロキシ。

OneUptime は外部クラウド中継やサードパーティへの依存なしに、Matrix ホームサーバーと直接通信します。

## Matrix を接続

:::steps
### ホームサーバーに専用ボットアカウントを作成

Matrix ホームサーバーに専用のボットユーザー（例: `@oneuptime-bot:matrix.internal.gov`）を登録し、そのボット用に長期間有効なアクセストークンを発行します。人が使う個人アカウントは流用しないでください。

### 既存ルームへボットを招待

OneUptime が投稿すべき既存の Matrix ルームすべてにボットユーザーを招待します。OneUptime がインシデントやアラートごとに自動作成するルームでは、ボットがすでにルームの作成者であり、そのままルームに残ります。

### OneUptime でテストして接続

**プロジェクト設定** > **ワークスペース** > **Matrix** を開きます。**接続をテスト** をクリックすると、ホームサーバー URL（例: `https://matrix.internal.gov`）とボットのアクセストークンを、保存せずに `/_matrix/client/v3/account/whoami` で検証できます。次に **Matrix を接続** をクリックしてホームサーバー URL とボットのアクセストークンを入力し、必要に応じて **その他の項目** を開いて次の項目を設定します。

- **既定のルーム公開範囲**: 自動作成されるインシデントルームを **非公開（招待制）**（既定）または **公開** に設定します。
- **Web クライアント URL**: 自社の Element、Tchap、BwMessenger の Web URL（例: `https://element.internal.gov`）。設定すると **Matrix で開く** ボタンが `matrix.to` ではなく自社のクライアントでルームを開きます。
- **Appservice HS トークン**: ボットコマンドと絵文字リアクションを受信する場合の、Matrix Appservice 登録ファイルの `hs_token`。

ワークスペースが接続されるまでは、インシデント、アラート、定期メンテナンス、モニター、オンコールの各メニューの **ワークスペース** セクションに **ワークスペースを接続** があり、ここからもこのページに移動できます。

### 通知ルールを追加

**インシデント** > **ワークスペース** > **Matrix**（またはアラート、モニター、オンコール、定期メンテナンス、セキュリティイベント、SLO）でルールを作成します。**ワークスペース** セクションにはプロジェクトが接続したチャットワークスペースだけが表示されるので、 **Matrix** は接続後に表示されます。[通知ルール](#通知ルール)を参照してください。
:::

ボットアクセストークンと Appservice `hs_token` は OneUptime サーバー側のみに暗号化保存され、ブラウザへ返却されません。

## 自分の Matrix アカウントを接続

自分の権限でボットコマンド（`!ack`、`!resolve`、`!note`）を実行し、OneUptime が自動作成するインシデントルームに招待されるようにするには、Matrix ユーザー ID を連携します。

:::steps
### 確認リンクをリクエスト

**ユーザー設定** > **ワークスペース** > **Matrix** を開き、**Matrix アカウントを接続** をクリックして完全な Matrix ユーザー ID（例: `@alice:matrix.internal.gov`）を入力します。

### Matrix のダイレクトメッセージからリンクを開く

OneUptime があなたをダイレクトメッセージルームに招待し、そこに確認リンクを送信します。リンクごとに新しいルームになります。そのリンクを 15 分以内に同じブラウザで開いてください。
:::

確認リンクは 1 回限り有効で、要求元のブラウザセッションに紐づき、15 分で失効します。OneUptime のセッションと Matrix アカウントの両方を掌握していない限り、他人の Matrix アカウントを連携することは誰にもできません。

## 通知ルール

Matrix 通知ルールは **ワークスペース** > **Matrix** 配下の 7 製品すべてで利用できます: **インシデント**（インシデントエピソードと概要を含む）、**アラート**（アラートエピソードと概要を含む）、**定期メンテナンス**、**モニター**、**オンコール**、**セキュリティイベント**、**SLO**。条件とルールの詳細は[通知ルール](/docs/workspace-connections/slack#通知ルール)を参照してください。

- **既存ルーム**: ルーム名、ルームエイリアス（`#ops:matrix.internal.gov`）、または正規のルーム ID（`!roomid:matrix.internal.gov`）をカンマ区切りで指定します。
- **自動作成インシデントルーム**: OneUptime はインシデント、アラート、エピソード、メンテナンスイベントごとに、プロジェクトの既定のルーム公開範囲（既定は招待制の非公開）で Matrix ルームを作成し、Matrix アカウントを連携済みの担当者を招待して、レコードのページに **Matrix で開く** ボタンと **Matrix ルーム** メンバーカードを追加します。
- **ルームのトピック**: OneUptime がインシデント、アラート、エピソード、メンテナンスイベントのために作成するルームは、トピックでレコードの現在の状況を示し、それが変わるとトピックも変わります。Slack チャネルのトピックと同じです: [チャネルのトピック](/docs/workspace-connections/slack#チャネルのトピック) を参照してください。トピックを人に任せるには、ルールの **送信先** ステップの **その他の項目** で **チャネルのトピックを最新に保つ** をオフにします。
- **長い説明**: レコードを知らせるメッセージには、その説明の全文が含まれます。長い説明をルームに出さないようにするには、ルールの **メッセージ内の説明** で **最初の数行** または **説明なし** を選びます: [メッセージ内の説明](/docs/workspace-connections/slack#メッセージ内の説明) を参照してください。
- **整形メッセージ**: OneUptime はすべての更新を、プレーンテキストの `body` とサニタイズ済みの `org.matrix.custom.html` `formatted_body` の両方で投稿し、引用したインシデントのタイトルや説明に含まれる `@room` を無害化して、信頼できないテキストがルーム全体に通知されることがないようにします。

## ボットコマンドと Appservice

担当者が Matrix ルームから直接インシデントの確認、解決、コメントを行えるようにするには、Synapse または Dendrite に OneUptime を Matrix Application Service（Appservice）として登録します。

### 対応コマンドとリアクション

インシデント、アラート、インシデントエピソード、またはアラートエピソードによって作成された、またはそれらに紐づく任意の Matrix ルームで利用できます。

| Matrix での操作 | OneUptime 側の動作 |
| --- | --- |
| `!ack` / `!acknowledge` | 送信者として対象のインシデント・アラート・エピソードを確認します。 |
| `!resolve` | 送信者として対象のインシデント・アラート・エピソードを解決します。 |
| `!note <message>` | 対象のインシデント・アラート・エピソードに非公開の内部メモを追加します。 |
| `!help` | 利用可能なコマンド一覧をルームに投稿します。 |
| 👀 または 👍 でリアクション | 対象のインシデント・アラート・エピソードを確認します。 |
| ✅ でリアクション | 対象のインシデント・アラート・エピソードを解決します。 |

### Synapse Appservice 登録

ランダムな `as_token` と `hs_token` を生成し、登録ファイルを Synapse ホストに保存して、同じ `hs_token` を **プロジェクト設定** > **ワークスペース** > **Matrix** の **その他の項目** に入力します。

```yaml title="oneuptime-appservice.yaml"
id: oneuptime-matrix
url: "https://<your-oneuptime-host>/api/matrix/appservice/<your-project-id>"
as_token: "<random-64-char-as-token>"
hs_token: "<random-64-char-hs-token>"
sender_localpart: oneuptime-bot
namespaces:
  users: []
  aliases: []
  rooms: []
```

Synapse の `homeserver.yaml` の `app_service_config_files` でこのファイルを参照し、Synapse をリロードします。

```yaml title="homeserver.yaml"
app_service_config_files:
  - /etc/matrix-synapse/oneuptime-appservice.yaml
```

> [!IMPORTANT]
> OneUptime は Appservice の `hs_token` をすべての `PUT /_matrix/app/v1/transactions/:txnId` リクエストで定数時間比較により検証し、トランザクション ID を重複排除し、ループを防ぐためにボット自身が送信したイベントを無視し、インシデントやアラートを変更する前に、送信者が連携した OneUptime のプロジェクト権限を適用します。

## ネットワーク、内部 CA、E2EE

- **プライベートネットワークとエアギャップ環境**: OneUptime は HTTPS で Matrix ホームサーバーへ直接接続します。セルフホスト環境で RFC 1918 / 内部ホームサーバーに接続する場合は、`ALLOW_PRIVATE_NETWORK_WEBHOOKS=true` を設定するか、ホームサーバーのホストを `PRIVATE_NETWORK_WEBHOOK_ALLOWLIST` に追加してください。
- **内部エンタープライズ PKI / カスタム CA**: Matrix ホームサーバーが内部認証局の発行した証明書を使う場合は、Helm の `ssl.trustedCaBundle` または Docker Compose の `NODE_EXTRA_CA_CERTS` を設定します。OneUptime のアウトバウンド Matrix クライアントは、設定した CA バンドルを自動的に信頼します。[エアギャップインストール](/docs/installation/air-gapped)を参照してください。
- **エンドツーエンド暗号化（E2EE）**: Matrix の標準 Client-Server API は平文の `m.room.message` イベントを投稿します。インシデントルームについては、OneUptime 用に作成されるインシデントルームのルーム暗号化を無効にして、ボットがデバイスキーの管理なしでネイティブに読み取りと投稿を行えるようにしてください。セキュリティポリシーで全ルームに E2EE が必須の場合（例: 厳格な Tchap や BwMessenger のスペース）は、OneUptime とホームサーバーの間に [Pantalaimon](https://github.com/matrix-org/pantalaimon) を E2EE 対応のリバースプロキシとして配置し、OneUptime の **ホームサーバー URL** を Pantalaimon に向けてください。

## トラブルシューティング

| 症状 | 対処方法 |
| --- | --- |
| **接続をテスト** が `401` / `M_UNKNOWN_TOKEN` で失敗する | ホームサーバーでボットのアクセストークンを再発行し、**プロジェクト設定** > **ワークスペース** > **Matrix** から再接続してください。 |
| 投稿が `403` / `M_FORBIDDEN` で失敗する | 対象の Matrix ルームにボットユーザーを招待するか、ボットが `m.room.message` イベントの送信とユーザーの招待を許可されるように、ルームのパワーレベルを確認してください。 |
| 内部ホームサーバーで TLS 証明書エラーが発生する | `ssl.trustedCaBundle`（Helm）または `NODE_EXTRA_CA_CERTS`（Docker Compose）に内部 CA 証明書を追加して OneUptime を再起動してください。 |
| ボットコマンド（`!ack`、`!resolve`、`!note`）が反応しない | Appservice の `url` と `hs_token` が **プロジェクト設定** > **ワークスペース** > **Matrix** の設定と一致していることを確認し、Synapse が HTTPS で OneUptime に到達できることを確かめ、担当者が **ユーザー設定** > **ワークスペース** > **Matrix** で自分の Matrix ユーザー ID を連携済みであることを確認してください。 |
| メッセージが復号できないと表示される | ボットが直接投稿するインシデントルームは非暗号化である必要があります。そうでない場合は、通信が Pantalaimon などの E2EE デーモンを経由する必要があります。 |

## 次のステップ

:::cards
- [Slack](/docs/workspace-connections/slack): ワークスペース通知ルールの条件とサマリーの完全ガイド。
- [Mattermost](/docs/workspace-connections/mattermost): セルフホスト型チャット連携リファレンス。
- [エアギャップインストール](/docs/installation/air-gapped): 内部 PKI とプライベートレジストリで OneUptime をオフライン運用する。
:::
