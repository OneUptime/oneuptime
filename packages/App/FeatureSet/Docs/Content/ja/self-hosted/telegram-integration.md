# Telegram 統合

セルフホストの OneUptime サーバーに [Telegram](https://telegram.org) ボットを接続すると、オンコール担当者がアラート、インシデント、ステータス更新を Telegram で直接受け取れます。[@BotFather](https://t.me/BotFather) を使ったセットアップは約 1 分で完了し、VPN やファイアウォールの背後でもインバウンドポートや `curl` コマンドなしでそのまま動作します。

:::cards
- [ボットを接続する](#ボットを接続する): `@BotFather` でボットを作成し、1 ステップで接続します。
- [テストメッセージを送信する](#テストメッセージを送信する): ボットが Telegram チャットに配信できることを確認します。
- [プロジェクトで Telegram を有効にする](#プロジェクトで-telegram-を有効にする): プロジェクトごとに Telegram をオンにし、アカウントをリンクします。
- [ポーリングと Webhook](#ポーリングと-webhook): OneUptime が `/start` 認証メッセージを受信する方法。
- [トラブルシューティング](#トラブルシューティング): よくある Telegram エラーとその対処方法。
:::

## 仕組み

```mermaid title="Telegram ボットによるリンクと通知"
flowchart TB
    responder["担当者が /start<br/>コードを送信"] --> telegram["Telegram Bot API"]
    telegram -->|"ポーリングまたは Webhook"| oneuptime["OneUptime"]
    oneuptime -->|"アウトバウンド HTTPS"| alert["担当者のチャットへ<br/>アラート配信"]
```

アラートの送信には常に OneUptime から `api.telegram.org` へのアウトバウンド HTTPS を使用します。個人の Telegram アカウントをリンクするには、各担当者がボットへ `/start <code>` を送信し、OneUptime がチャット ID を取得します。既定では OneUptime がアウトバウンド HTTPS でこれらのメッセージをポーリングする（**Poll Telegram for Messages**）ため、インターネットからサーバーへの受信アクセスは不要です。

## ボットを接続する

:::steps
### Telegram でボットを作成する

Telegram を開き、[@BotFather](https://t.me/BotFather) とのチャットで `/newbot` を送信します。案内に従って表示名と `bot` で終わるユーザー名（例: `OneUptimeAlertsBot`）を選びます。BotFather が返すボットトークン（例: `8012345678:ABCdefGHIjklMNOpqrsTUVwxyz-0987654321`）をコピーします。

### OneUptime にトークンを貼り付ける

管理ダッシュボードで **設定 → Telegram** を開き、**Bot Token** にトークンを貼り付けて **Connect Bot** をクリックします。

OneUptime が Telegram でトークンを検証し、ボットのユーザー名を自動入力して **Poll Telegram for Messages** をオンにします。
:::

設定保存時にサーバーが `api.telegram.org` に到達できない場合は、トークン入力欄の下にある **Enter bot username manually** をクリックして **Bot Token** と **Bot Username** を直接保存してください。

## テストメッセージを送信する

:::steps
### ボットとのチャットを開始する

Telegram でボットを開き（**Telegram Bot** カード上部の `@username` リンクをクリック）、`/start` を送信します。Telegram では、ユーザーが先にチャットを開始するまでボットからメッセージを送信できません。

### チャット ID を確認する

Telegram で [@userinfobot](https://t.me/userinfobot) に任意のメッセージを送信すると、数値のチャット ID が表示されます。

### テストを送信する

**Send Test Message** にそのチャット ID を入力し、**Send Test Message** をクリックします。Telegram にテスト通知が届くことを確認します。
:::

## プロジェクトで Telegram を有効にする

:::steps
### 各プロジェクトで Telegram をオンにする

新しいプロジェクトでは Telegram は既定でオフになっています。プロジェクト所有者、**請求管理者**、または **Manage Billing** の権限を持つ人が **プロジェクト設定 → 通知 → 通知チャネル** で **Telegram** をオンにします。プロジェクト管理者はこのスイッチを変更できません。

### 担当者がアカウントをリンクする

チームメンバーは **ユーザー設定 → 通知方法 → Telegram** を開き、**Add Telegram Account** をクリックします。**Verify Telegram Account** ダイアログがすぐに開くので、QR コードをスキャンするか **Open in Telegram** をクリックするか `/start` コマンドをコピーして Telegram に送信し、**I've sent the message — check** をクリックします。

### イベントとオンコールルールを選ぶ

アカウントを認証すると、既定のオンコールルールがすぐに追加されます。担当者は **ユーザー設定 → 通知設定** で受け取る更新内容を選び、**ユーザー設定 → 私への連絡方法** でページング順を調整できます。
:::

## ポーリングと Webhook

ユーザーはボットに `/start <code>` を送信して Telegram アカウントをリンクします。OneUptime は次の 2 通りの方法でメッセージを受け取れます。

| モード | 適した用途 | 必要なインバウンドアクセス |
| --- | --- | --- |
| **Poll Telegram for Messages**（既定） | VPN やファイアウォールの背後を含むほぼすべての環境 | なし（アウトバウンド HTTPS のみ） |
| **Webhook**（任意） | Telegram からのプッシュ配信を希望する公開 HTTPS 環境 | HTTPS 経由の `POST /api/notification/telegram/webhook` |

### ポーリング（推奨）

**Connect Bot** を実行すると **Poll Telegram for Messages** が自動でオンになります。OneUptime は数秒おきにアウトバウンド HTTPS で新しい `/start` メッセージを取得するため、Webhook シークレットもインバウンドのファイアウォール規則も不要です。ボットに以前の Webhook が登録されていた場合、Telegram は Webhook と `getUpdates` の両方には配信しないため、OneUptime が自動で削除します。

### Webhook（任意）

サーバーが公開 HTTPS で到達可能で、Telegram から `/start` メッセージを直接プッシュ受信したい場合:

:::steps
### More settings を開く

**Admin Dashboard → 設定 → Telegram** のページ下部にある **More settings** を展開します。

### ポーリングをオフにする

**Poll Telegram for Messages** をオフにします。

### ワンクリックで Webhook を登録する

**Register Webhook** をクリックします。OneUptime が 43 文字の強力なシークレットトークンを生成・保存し、`POST /api/notification/telegram/webhook` に対して Telegram の `setWebhook` API を自動呼び出しします。
:::

同じセクションで **Check Status** をクリックすると Telegram に登録中の URL・保留中の更新数・最新の配信エラーを確認でき、**Rotate Secret** で新しい `X-Telegram-Bot-Api-Secret-Token` シークレットを作成して Telegram を更新できます。カスタムのリバースプロキシ URL を使う場合は **Show manual curl command** を展開してください。

Telegram は `149.154.160.0/20` と `91.108.4.0/22` から Webhook リクエストを送信するため、ファイアウォールで受信元をこれらの範囲に制限できます。[VPN やファイアウォールの背後](/docs/self-hosted/behind-a-firewall#telegram) を参照してください。

## トラブルシューティング

:::details "Forbidden: bot can't initiate conversation with a user"
Telegram では、ユーザーが先にボットとチャットを開始するまでボットからメッセージを送信できません。Telegram でボットを開き、`/start` を送信してから再度 **Send Test Message** を試してください。
:::

:::details "Telegram did not accept this bot token" または "Unauthorized"
`@BotFather` のトークン全体（`digits:characters`）を余分な空白や文字なしでコピーしたか確認してください。`@BotFather` でトークンを取り消した場合は **Edit Bot** をクリックして現在のトークンを保存します。
:::

:::details チームメンバーがプロジェクトで Telegram アカウントを追加できない
Telegram はすべてのプロジェクトで既定オフです。プロジェクト所有者、**請求管理者**、または **Manage Billing** の権限を持つ人に **プロジェクト設定 → 通知 → 通知チャネル** で **Telegram** をオンにするよう依頼してください。
:::

:::details アカウント認証が「Still waiting」のまま進まない
**Admin Dashboard → 設定 → Telegram** の **More settings** を展開します。**Poll Telegram for Messages** がオンの場合はサーバーが HTTPS で `api.telegram.org` に到達できるか確認してください。Webhook を使用している場合は **Check Status** をクリックし、証明書やファイアウォールのエラーなく Telegram が HTTPS エンドポイントへ到達しているか確認します。
:::

:::details "Telegram webhooks require an HTTPS URL"
Telegram は信頼された TLS 証明書を持つ公開 HTTPS エンドポイントにのみ Webhook を配信します。OneUptime サーバーが平文 HTTP またはプライベートネットワークで動作している場合は **Poll Telegram for Messages** をオンのままにしてください。
:::

## 次のステップ

:::cards
- [通知方法](/docs/notifications/notification-methods): 担当者が Telegram アカウントをリンクして認証する手順。
- [VPN やファイアウォールの背後](/docs/self-hosted/behind-a-firewall#telegram): OneUptime を公開インターネットに出さずに Telegram アラートを使う方法。
- [Telegram ワークフローステップ](/docs/integrations/telegram): ワークフローから Telegram グループやチャンネルにアラート・インシデント更新を投稿します。
- [通知配信メトリクス](/docs/self-hosted/notification-delivery-metrics): Telegram の配信率と失敗数を計測します。
:::
