# WhatsApp 統合

[Meta WhatsApp Business Platform](https://business.facebook.com/) アカウントをセルフホストの OneUptime サーバーに接続すると、オンコール担当者がアラート、インシデント、確認コードを WhatsApp で受け取れます。送信に必要なのは永続的な **Access Token** と数値の **Phone Number ID** の 2 つだけで、受信ポート不要のアウトバウンド HTTPS で動作します。

:::cards
- [Meta WhatsApp を接続する](#meta-whatsapp-を接続する): System User トークンを作成し、1 ステップで認証情報を検証します。
- [メッセージテンプレートを承認する](#メッセージテンプレートを承認する): 必須の 2 つのテンプレートから始め、承認ステータスをリアルタイムで確認します。
- [テストメッセージを送信する](#テストメッセージを送信する): `oneuptime_test_notification` で配信を確認します。
- [プロジェクトで WhatsApp を有効にする](#プロジェクトで-whatsapp-を有効にする): プロジェクトごとに WhatsApp をオンにし、メンバーが番号を確認できるようにします。
- [配信ステータス Webhook（オプション）](#配信ステータス-webhookオプション): Meta からの Delivered、Read、Failed 通知を追跡します。
- [トラブルシューティング](#トラブルシューティング): よくある Meta WhatsApp エラーとその解決方法。
:::

## 仕組み

```mermaid title="Meta WhatsApp によるアラート送信とオプションの配信更新"
flowchart TB
    oneuptime["OneUptime"] -->|"アウトバウンド HTTPS<br/>（テンプレート送信）"| meta["Meta Graph API"]
    meta --> responder["担当者の WhatsApp"]
    meta -.->|"オプションの署名付き Webhook<br/>（Delivered / Read / Failed）"| oneuptime
```

すべての送信アラートと確認コードは OneUptime から `graph.facebook.com` へアウトバウンド HTTPS で送信されます。Meta では企業発信のすべての WhatsApp メッセージに承認済みテンプレートが必要です。配信ステータス Webhook はオプションで、未設定でもアラートは通常通り送信されますが、設定すると `Delivered`、`Read`、`Failed` が WhatsApp ログとオンコールタイムラインに記録されます。

## Meta WhatsApp を接続する

:::steps
### Meta Business Manager で System User トークンを作成する

[Meta Business Manager](https://business.facebook.com/) にサインインし、**Business Settings → Accounts → WhatsApp Accounts** を開いて承認済み送信番号のアカウントを選択します。**Business Settings → Users → System Users** で **Admin** システムユーザーを作成し、その WhatsApp Business Account に割り当てて `whatsapp_business_messaging` と `whatsapp_business_management` 権限を持つ永続トークンを生成します。

### Access Token と Phone Number ID をコピーする

Meta WhatsApp Manager から送信番号の永続 **Access Token** と数値の **Phone Number ID** をコピーします。整形された電話番号ではなく、数値の **Phone Number ID** をコピーしてください。

### 管理ダッシュボードで接続する

管理ダッシュボードで **設定 → WhatsApp** を開き、**Access Token** と **Phone Number ID** を貼り付けて **Connect WhatsApp** をクリックします。

OneUptime は保存前に両方の認証情報を Meta Graph API でリアルタイム検証します。保存時にサーバーが `graph.facebook.com` に到達できない場合は、**Connect WhatsApp** の下にある **Save credentials without verifying** をクリックしてください。
:::

## メッセージテンプレートを承認する

[Meta WhatsApp Manager](https://business.facebook.com/wa/manage/message-templates/) で名前、言語（`en`）、変数プレースホルダーが完全一致するテンプレートが承認されるまで、Meta は WhatsApp テンプレートメッセージをブロックします。

まずは必須の 2 つのテンプレートを作成します：

| テンプレート名 | カテゴリ | 用途 |
| --- | --- | --- |
| `oneuptime_test_notification` | Utility | **管理ダッシュボード → 設定 → WhatsApp** の **Send Test Message** |
| `oneuptime_verification_code` | Authentication | 担当者が WhatsApp 番号を追加する際の 6 桁確認コード |

**管理ダッシュボード → 設定 → WhatsApp** では、必須の 2 テンプレートが **Message Templates** カードに表示され、名前と本文をワンクリックでコピーできます。すべてのオンコールおよびオーナー通知テンプレートを検索・コピーするには **Browse All Templates** をクリックします。

### 承認ステータスをリアルタイムで確認する

**More settings** を展開し、**Edit Meta IDs** をクリックして **Business Settings → Business Info**（または **Business Settings → WhatsApp Accounts → Settings**）の数値 **Business Account ID**（WABA ID）を保存します。次に **Message Templates** の **Check Approval Status** をクリックすると、Approved、Pending、Missing、Rejected の件数を Meta Graph API から直接取得できます。

## テストメッセージを送信する

:::steps
### テスト用テンプレートの承認を確認する

`oneuptime_test_notification` が Meta WhatsApp Manager で承認済みであることを確認します。

### テストを送信する

**Send Test Message** で国番号付きの完全な E.164 形式の電話番号（例：`+11234567890`）を入力し、**Send Test Message** をクリックします。WhatsApp にメッセージが届くことを確認してください。
:::

## プロジェクトで WhatsApp を有効にする

:::steps
### 各プロジェクトで WhatsApp をオンにする

WhatsApp はすべての新規プロジェクトで既定ではオフです。プロジェクト所有者、**Billing Admin**、または **Manage Billing** 権限を持つユーザーが **プロジェクト設定 → 通知 → 通知チャネル** で **WhatsApp** をオンにします。プロジェクト管理者はこのスイッチを変更できません。

### 担当者が番号を追加して確認する

チームメンバーは **ユーザー設定 → 通知方法 → WhatsApp** を開き、**Add WhatsApp Number** をクリックして `oneuptime_verification_code` で届く 6 桁の確認コードを入力します。

### イベントとオンコールルールを選択する

番号を確認すると既定のオンコールルールが即座に追加されます。担当者は **ユーザー設定 → 通知設定** で WhatsApp 通知の対象イベントを選び、**ユーザー設定 → 私への連絡方法** で通知順を調整できます。
:::

## 配信ステータス Webhook（オプション）

アラートと確認コードは Webhook なしでも動作します。サーバーがパブリック HTTPS で到達可能であり、Meta から `Delivered`、`Read`、`Failed` を受信したい場合：

:::steps
### Verify Token を生成し App Secret を保存する

**管理ダッシュボード → 設定 → WhatsApp** でページ下部の **More settings** を展開します。**Generate Verify Token** をクリックすると OneUptime が強力な **Webhook Verify Token** を生成・保存します。次に [Meta for Developers](https://developers.facebook.com/apps/) を開き、**Settings → Basic** から **App Secret** をコピーして **Edit Webhook Settings** で保存します。

### Meta for Developers で購読する

Meta アプリで **WhatsApp → Configuration → Webhooks** を開き **Configure** をクリックします。**Webhook Callback URL**（`https://<your-host>/api/notification/whatsapp/webhook`）と **Webhook Verify Token** を貼り付けて検証し、`messages` フィールドを購読します。
:::

OneUptime はすべての受信 `POST /api/notification/whatsapp/webhook` リクエストで **App Secret** を使って `X-Hub-Signature-256` ヘッダーを検証し、未署名または不正なリクエストを拒否します。ファイアウォールの注意点は [VPN またはファイアウォールの背後](/docs/self-hosted/behind-a-firewall#whatsapp) を参照してください。

## トラブルシューティング

:::details 「Meta rejected this access token」またはトークン期限切れエラー
Meta の API Setup ページの一時トークンは 24 時間で失効します。Meta Business Manager で **Admin** System User 用の永続トークンを `whatsapp_business_messaging` と `whatsapp_business_management` 権限付きで生成し、**Edit Credentials** から更新してください。
:::

:::details テスト送信時の「Template name does not exist in the translation」
Meta WhatsApp Manager で `oneuptime_test_notification`（言語 `en`）を作成し、承認を待ちます。**Business Account ID** を保存して **Check Approval Status** をクリックし、**Approved** になっていることを確認してください。
:::

:::details プロジェクトでチームメンバーが WhatsApp 番号を追加できない
WhatsApp は各プロジェクトで既定ではオフです。プロジェクト所有者、**Billing Admin**、または **Manage Billing** 権限を持つユーザーに **プロジェクト設定 → 通知 → 通知チャネル** で **WhatsApp** をオンにしてもらいましょう。
:::

:::details 配信ステータスが「Delivered」や「Read」にならず「Sent」のままになる
**管理ダッシュボード → 設定 → WhatsApp** の **More settings** を展開し、**Webhook Verify Token** と **App Secret** の両方が設定されていること、`/api/notification/whatsapp/webhook` がパブリック HTTPS で到達可能であること、Meta アプリで `messages` フィールドが購読されていることを確認してください。
:::

## 次のステップ

:::cards
- [通知方法](/docs/notifications/notification-methods): 担当者が WhatsApp 番号を追加・確認する手順。
- [VPN またはファイアウォールの背後](/docs/self-hosted/behind-a-firewall#whatsapp): パブリックインターネットに公開せず WhatsApp アラートを送信する。
- [通知配信メトリクス](/docs/self-hosted/notification-delivery-metrics): WhatsApp の配信率と失敗率を計測する。
- [Telegram 統合](/docs/self-hosted/telegram-integration): WhatsApp と併用して Telegram ボットを接続する。
:::
