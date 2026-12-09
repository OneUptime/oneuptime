# Matrix

OneUptime を任意の Matrix ホームサーバー（Synapse、Dendrite、Conduit）や Element、Tchap、BwMessenger などのソブリン Matrix 環境に接続します。インシデント、アラート、エピソード、定期メンテナンス、モニター、SLO、オンコール更新を Matrix ルームへ投稿し、専用の非公開ルームを自動作成して、ボットコマンドやリアクションから直接対応できます。

:::cards
- [Matrix を接続](#matrix-を接続): ホームサーバーでボットアカウントを作成し、プロジェクトを接続します。
- [自分のアカウントを接続](#自分の-matrix-アカウントを接続): Matrix ユーザー ID を連携して自分の権限でコマンドを実行します。
- [通知ルール](#通知ルール): 既存ルームへの投稿や、インシデントごとの専用ルーム自動作成を設定します。
- [ボットコマンドと Appservice](#ボットコマンドと-appservice): `!ack`、`!resolve`、`!note` やリアクション用に Synapse / Dendrite を設定します。
- [ネットワーク、内部 CA、E2EE](#ネットワーク内部-cae2ee): セルフホスト通信、独自 CA 信頼設定、ルーム暗号化の指針。
:::

## 仕組み

```mermaid title="OneUptime のイベントから Matrix ルームへ"
flowchart TB
    event["インシデントやアラート<br/>が作成・更新される"] --> rules{"条件に一致する<br/>通知ルール"}
    rules -->|"専用ルームを<br/>自動作成"| own["担当者を招待した<br/>非公開ルーム"]
    rules -->|"既存ルームへ<br/>投稿"| existing["既存の Matrix ルーム"]
    own --> message["Client-Server API v3 で<br/>整形メッセージを投稿"]
    existing --> message
    message -->|"!ack / !resolve / !note<br/>またはリアクション"| change["Appservice が本人の権限で<br/>OneUptime を更新"]
```

2 つの接続で連携が機能します。

- **プロジェクト接続**, 一度だけ設定します。専用の Matrix ボット（例: `@oneuptime-bot:matrix.internal.gov`）のアクセストークンを OneUptime サーバーに暗号化保存し、`/_matrix/client/v3` 経由で投稿・ルーム作成・招待を行います。
- **個人アカウント接続**: 各担当者がダイレクトメッセージの単回利用リンクから自分の Matrix ユーザー ID（`@alice:matrix.internal.gov`）を連携します。コマンドとリアクションは本人のプロジェクト権限で実行されます。

## 始める前に

- **必要なロール:** **Project Owner**、**Project Admin**、または **Project Member**。切断には **Project Owner** または **Project Admin** が必要です。
- **Matrix ホームサーバー** （Synapse、Dendrite、Conduit、または Element / Tchap / BwMessenger）で専用ボットアカウントとアクセストークンを発行できること。
- **非暗号化のインシデントルーム** （ボット運用ルームの推奨設定）、または全ルーム E2EE が必須の場合は Pantalaimon などのローカル暗号化プロキシ。

OneUptime は外部クラウド中継を使わず、Matrix ホームサーバーと直接通信します。

## Matrix を接続

:::steps
### ホームサーバーに専用ボットアカウントを作成

ホームサーバーに専用ボット（例: `@oneuptime-bot:matrix.internal.gov`）を登録し、長期アクセストークンを発行します。個人アカウントは流用しないでください。

### 既存ルームへボットを招待

OneUptime が投稿したい既存の Matrix ルームにボットを招待します。自動作成されるインシデントルームではボット自身が作成者として参加し続けます。

### OneUptime でテストして接続

**プロジェクト設定** > **ワークスペース** > **Matrix** を開きます。**接続をテスト** でホームサーバー URL（`https://matrix.internal.gov`）とトークンを保存せずに `/_matrix/client/v3/account/whoami` で検証できます。次に **Matrix を接続** をクリックし、URL とトークンを入力して必要に応じて **その他の項目** を開きます。

- **既定のルーム公開範囲**: 自動作成ルームを **非公開（招待制）**（既定）または **公開** に設定します。
- **Web クライアント URL**: Element、Tchap、BwMessenger の Web URL（`https://element.internal.gov`）。設定すると **Matrix で開く** が `matrix.to` の代わりに自社クライアントを開きます。
- **Appservice HS トークン**: ボットコマンドやリアクションを有効にするための Appservice 登録ファイルの `hs_token`。

ワークスペースが接続されるまでは、インシデント、アラート、定期メンテナンス、モニター、オンコールの各メニューの **ワークスペース** セクションに **ワークスペースを接続** があり、ここからもこのページに移動できます。

### 通知ルールを追加

**インシデント** > **ワークスペース** > **Matrix**（またはアラート、モニター、オンコール、定期メンテナンス、セキュリティイベント、SLO）でルールを作成します。**ワークスペース** セクションにはプロジェクトが接続したチャットワークスペースだけが表示されるので、 **Matrix** は接続後に表示されます。[通知ルール](#通知ルール)を参照してください。
:::

ボットアクセストークンと Appservice `hs_token` は OneUptime サーバー側のみに暗号化保存され、ブラウザへ返却されません。

## 自分の Matrix アカウントを接続

自分の権限で `!ack`、`!resolve`、`!note` を実行し、自動作成されたインシデントルームへ招待されるように Matrix ユーザー ID を連携します。

:::steps
### 確認リンクを送信

**ユーザー設定** > **ワークスペース** > **Matrix** を開き、**Matrix アカウントを接続** をクリックして完全な Matrix ユーザー ID（`@alice:matrix.internal.gov`）を入力します。

### Matrix のダイレクトメッセージからリンクを開く

OneUptime から確認リンク付きの DM が届きます。15 分以内に同じブラウザで開いてください。
:::

確認リンクは 1 回限り有効で、要求元のブラウザセッションに紐づき、15 分で失効します。

## 通知ルール

Matrix 通知ルールは **ワークスペース** > **Matrix** 配下の 7 製品すべて（**インシデント**、**アラート**、**定期メンテナンス**、**モニター**、**オンコール**、**セキュリティイベント**、**SLO**）で利用できます。条件の詳細は[通知ルール](/docs/workspace-connections/slack#通知ルール)を参照してください。

- **既存ルーム**: ルーム名、エイリアス（`#ops:matrix.internal.gov`）、またはルーム ID（`!roomid:matrix.internal.gov`）をカンマ区切りで指定します。
- **自動作成インシデントルーム**: OneUptime がインシデント・アラート・エピソード・メンテナンスイベントごとにルームを作成し、連携済み担当者を招待して **Matrix で開く** ボタンと **Matrix ルーム** メンバーカードを表示します。
- **整形メッセージ**: プレーンテキスト（`body`）とサニタイズ済み `org.matrix.custom.html`（`formatted_body`）を送信し、引用内の `@room` を無害化します。

## ボットコマンドと Appservice

Matrix ルームからインシデントの承認・解決・メモ追加を行えるようにするには、Synapse または Dendrite に OneUptime を Application Service（Appservice）として登録します。

### 対応コマンドとリアクション

インシデント、アラート、またはエピソードに紐づく Matrix ルームで利用できます。

| Matrix での操作 | OneUptime 側の動作 |
| --- | --- |
| `!ack` / `!acknowledge` | 送信者として対象のインシデント・アラート・エピソードを承認します。 |
| `!resolve` | 送信者として対象のインシデント・アラート・エピソードを解決します。 |
| `!note <message>` | 対象レコードに非公開の内部メモを追加します。 |
| `!help` | 利用可能なコマンド一覧をルームに投稿します。 |
| 👀 / 👍 | 対象のインシデント・アラート・エピソードを承認します。 |
| ✅ | 対象のインシデント・アラート・エピソードを解決します。 |

### Synapse Appservice 登録

ランダムな `as_token` と `hs_token` を生成して Synapse ホストに保存し、同じ `hs_token` を **プロジェクト設定** > **ワークスペース** > **Matrix** の **その他の項目** に入力します。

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

Synapse の `homeserver.yaml` の `app_service_config_files` に追加してリロードします。

```yaml title="homeserver.yaml"
app_service_config_files:
  - /etc/matrix-synapse/oneuptime-appservice.yaml
```

> [!IMPORTANT]
> OneUptime はすべての `PUT /_matrix/app/v1/transactions/:txnId` リクエストで `hs_token` を定数時間検証し、トランザクション ID を重複排除し、ボット自身のイベントを無視した上で連携ユーザーのプロジェクト権限を強制します。

## ネットワーク、内部 CA、E2EE

- **プライベートネットワークとエアギャップ環境**: OneUptime は HTTPS で Matrix ホームサーバーへ直接接続します。内部 RFC 1918 アドレスへ接続する場合は `ALLOW_PRIVATE_NETWORK_WEBHOOKS=true` または `PRIVATE_NETWORK_WEBHOOK_ALLOWLIST` を設定してください。
- **内部 PKI / カスタム CA**: 内部認証局の証明書を使う場合は Helm の `ssl.trustedCaBundle` または Docker Compose の `NODE_EXTRA_CA_CERTS` を設定します。[エアギャップインストール](/docs/installation/air-gapped)を参照してください。
- **エンドツーエンド暗号化（E2EE）**: 標準 Client-Server API は平文の `m.room.message` を送信します。ボット用のインシデントルームでは暗号化を無効にするか、OneUptime とホームサーバーの間に [Pantalaimon](https://github.com/matrix-org/pantalaimon) を E2EE プロキシとして配置してください。

## トラブルシューティング

| 症状 | 対処方法 |
| --- | --- |
| **接続をテスト** が `401` / `M_UNKNOWN_TOKEN` で失敗する | ホームサーバーでボットのアクセストークンを再発行し、**プロジェクト設定** > **ワークスペース** > **Matrix** から再接続してください。 |
| 投稿が `403` / `M_FORBIDDEN` で失敗する | 対象ルームにボットを招待し、メッセージ送信と招待のパワーレベルを確認してください。 |
| 内部ホームサーバーで TLS 証明書エラーが発生する | `ssl.trustedCaBundle`（Helm）または `NODE_EXTRA_CA_CERTS`（Docker Compose）に内部 CA 証明書を追加して OneUptime を再起動してください。 |
| コマンド（`!ack`、`!resolve`、`!note`）が反応しない | Appservice の `url` と `hs_token` の一致、Synapse から OneUptime への HTTPS 到達性、および **ユーザー設定** > **ワークスペース** > **Matrix** での連携状態を確認してください。 |
| メッセージが復号できないと表示される | ボットが直接投稿するルームは非暗号化にするか、Pantalaimon などの E2EE プロキシ経由で接続してください。 |

## 次のステップ

:::cards
- [Slack](/docs/workspace-connections/slack): ワークスペース通知ルールの条件とサマリーの完全ガイド。
- [Mattermost](/docs/workspace-connections/mattermost): セルフホスト型チャット連携リファレンス。
- [エアギャップインストール](/docs/installation/air-gapped): 内部 PKI とプライベートレジストリで OneUptime をオフライン運用する。
:::
