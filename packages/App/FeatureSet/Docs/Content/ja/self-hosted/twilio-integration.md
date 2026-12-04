# Twilio 統合

セルフホストの OneUptime は、あなた自身の Twilio アカウントを通じて SMS と音声のアラートを送信し、料金は Twilio に直接支払います。Twilio の認証情報は、1 つのプロジェクト用またはインストール全体用に OneUptime のダッシュボードに保存します。コードからデプロイするインストールでは、代わりに環境変数でインストール全体のアカウントを設定でき、Helm チャートと Docker Compose がそれを渡します。詳しくは [環境変数でインストール全体のアカウントを設定する](#環境変数でインストール全体のアカウントを設定する) を参照してください。

> [!NOTE]
> 過去のマイグレーションで `TWILIO_ACCOUNT_SID`、`TWILIO_AUTH_TOKEN`、`TWILIO_PHONE_NUMBER` が一度だけ取り込まれました。これらの変数を変更しても、既存のインストールの認証情報は更新されません。更新されるのは下記の `GLOBAL_TWILIO_` 変数です。

:::cards
- [Twilio アカウントを準備する](#1-twilio-アカウントを準備する): 認証情報、電話番号、アカウントの制限。
- [認証情報を保存する](#2-oneuptime-に認証情報を保存する): 1 つのプロジェクト用、またはインストール全体用。
- [ネットワークアクセスを設定する](#3-ネットワークアクセスを設定する): Twilio がサーバーのどこに、いつ到達する必要があるか。
- [電話番号を確認する](#5-チームメンバーの電話番号を確認する): チームメンバーの番号の確認方法。
:::

## 1. Twilio アカウントを準備する

:::steps
### 認証情報をコピーする

[Twilio Console](https://console.twilio.com/) を開き、 **Account SID** と **Auth Token** をコピーします。

### 電話番号を取得する

必要な SMS や音声の機能を持つ Twilio の電話番号を取得します。各番号でできることは Twilio Console に表示されます。送信元と送信先の番号には、国番号を含む E.164 形式を使ってください。1 つの番号で両方をこなせない国では、通話用と SMS 用に 1 つずつ取得します。詳しくは [通話と SMS で番号を分ける](#通話と-sms-で番号を分ける) を参照してください。

### アカウントの制限を確認する

アカウントの残高、送信先の国の許可、適用される送信者登録の要件を確認します。トライアルアカウントには受信者、地域などの制限があり、OneUptime の実際のアラートが届かないことがあります。テストの前に [Twilio のアカウントとトライアルに関するドキュメント](https://www.twilio.com/docs/usage/tutorials/how-to-use-your-free-trial-account)を確認してください。本番ではアップグレードしたアカウントを使います。
:::

## 2. OneUptime に認証情報を保存する

認証情報は、1 つのプロジェクト用に保存するか、インストール全体用に一度だけ保存します。

| | プロジェクトの設定 | インストール全体の設定 |
| --- | --- | --- |
| 場所 | **プロジェクト設定 > 通知 > 通知チャネル** の **その他の設定** にある **Twilio 設定** カード | **Admin Dashboard > 設定 > 通話とSMS** |
| 設定できる人 | **プロジェクト所有者**、 **プロジェクト管理者**、またはカスタムロールの **Create Call and SMS** | マスター管理者 |
| Auth Token を読める人 | **プロジェクト所有者**、 **プロジェクト管理者**、またはカスタムロールの **Read Call and SMS**。設定を見られるほかの人にはそれ以外の部分が表示され、トークンは暗号化して保存されます | マスター管理者 |
| 用途 | SMS のプロジェクトのデフォルトである間のプロジェクトメンバーへの SMS、通話のプロジェクトのデフォルトである間のメンバーへの通話、割り当てられたステータスページ、この設定を使う着信ポリシー | それぞれのデフォルトの設定がないプロジェクトのメンバーへの SMS と通話 |

プロジェクトの設定を追加するには:

:::steps
1. **プロジェクト設定 > 通知 > 通知チャネル** に移動し、**その他の設定** を開きます。
2. **Twilio 設定** で **Twilio 設定を作成** を選択します。
3. 名前を入力し、 **このアカウントの用途** で、このアカウントから送るものを **通話と SMS**、 **SMS のみ**、 **通話のみ** から選びます。次に **Twilio アカウント SID**、 **Twilio 認証トークン**、そして選んだ用途に必要な番号を入力します。通話には **Twilio プライマリ電話番号**、 **SMS のみ** の場合は **Twilio SMS 電話番号** です。 **その他の項目** では、必要に応じてほかの国向けにカンマ区切りで **Twilio セカンダリ電話番号** を入力し、お使いの番号で SMS を送れない場合は **Twilio SMS 電話番号** を入力します。
4. **プロジェクトのデフォルトに設定** は、プロジェクトの最初の設定ではオンになっています。そのため、オンコール通知を含むプロジェクトメンバーへの SMS と通話は、保存した時点からこの設定を通ります。このアカウントをステータスページや着信専用にする場合はオフにしてください。2 つ目以降の設定はスイッチがオフの状態で始まります。これらのメッセージを移すには、スイッチをオンにするか、設定の行メニューから **プロジェクトのデフォルトに設定** を選びます。`isProjectDefault` を省略した API リクエストも同じように扱われます。SMS だけ、または通話だけを引き受ける設定では、メニューに **SMS のプロジェクトのデフォルトに設定** または **通話のプロジェクトのデフォルトに設定** と、どちらかが表示されます。
5. 保存します。プロジェクトには SMS 用と通話用のデフォルトが 1 つずつあるため、**SMS のみ** の設定と **通話のみ** の設定を両方ともデフォルトにできます。詳しくは [SMS だけ、または通話だけに使うアカウント](#sms-だけまたは通話だけに使うアカウント) を参照してください。ステータスページは、それぞれに明示的に割り当てられた設定を使います。

> [!IMPORTANT]
> **SMS** と **音声通話** はどのプロジェクトでも最初はオフになっており、オンにするまでプロジェクトの誰もそれらの電話番号を追加できません。同じページの **通知チャネル** カードでこれらをオンにできるのは、プロジェクト所有者、 **請求管理者**、または **Manage Billing** を持つ人です。
:::

インストール全体のデフォルトにする場合は、代わりに管理者が **Admin Dashboard > 設定 > 通話とSMS** を開き、アカウントが送るものを選び、Twilio の認証情報と電話番号を編集して保存します。メンバーへの通知は、プロジェクトにデフォルトの設定がないときにこのグローバル設定を使います。Auth Token は秘密にしてください。

### 環境変数でインストール全体のアカウントを設定する

新しいインストールを、手作業の設定なしで SMS と通話が使える状態で起動できます。Terraform など OneUptime をデプロイするツールから、環境変数でインストール全体のアカウントを設定してください。`GLOBAL_TWILIO_ACCOUNT_SID` が設定されると、アカウントは変数が表すものになります。**Admin Dashboard > 設定 > 通話とSMS** に保存されたアカウントは使われず、そのページにはこのアカウントが読み取り専用で、各フィールドを設定する変数とともに表示されます。代わりに Admin Dashboard でアカウントを設定するには、`GLOBAL_TWILIO_ACCOUNT_SID` を空のままにします。プロジェクトの設定には影響しません。

| 変数 | Helm の値 | 内容 |
| --- | --- | --- |
| `GLOBAL_TWILIO_ACCOUNT_SID` | `twilio.accountSid` | Account SID。これを設定すると、OneUptime がほかの変数を読み取ります |
| `GLOBAL_TWILIO_AUTH_TOKEN` | `twilio.authToken`、または `twilio.existingSecret.name` で指定した Secret | Auth Token |
| `GLOBAL_TWILIO_USED_FOR` | `twilio.usedFor` | `calls-and-sms`（空のときも同じ）、`sms-only`、`calls-only` のいずれか |
| `GLOBAL_TWILIO_PRIMARY_PHONE_NUMBER` | `twilio.primaryPhoneNumber` | 通話の発信元となる、国番号付きの番号。`sms-only` では不要です |
| `GLOBAL_TWILIO_SECONDARY_PHONE_NUMBERS` | `twilio.secondaryPhoneNumbers` | 任意のカンマ区切りの番号。その国の受信者には、プライマリ番号の代わりにこれらが使われます |
| `GLOBAL_TWILIO_SMS_PHONE_NUMBERS` | `twilio.smsPhoneNumbers` | すべての SMS の送信元となる、カンマ区切りの番号。`sms-only` では必須です |
| `GLOBAL_TWILIO_CALL_VOICE` | `twilio.callVoice` | 任意。通話で使う音声で、[通話で使われる音声](#通話で使われる音声) の音声のいずれかです。`GLOBAL_TWILIO_ACCOUNT_SID` があってもなくても読み取られ、設定されている間は、Admin Dashboard の **通話の音声** に読み取り専用で表示されます |
| `GLOBAL_TWILIO_LET_PROJECTS_CHOOSE_CALL_VOICE` | `twilio.letProjectsChooseCallVoice` | 任意。`true` または `false` で、各プロジェクトが独自の音声を選ぶかどうかを指定します。[独自の音声を選ぶプロジェクト](#独自の音声を選ぶプロジェクト) を参照してください。`GLOBAL_TWILIO_ACCOUNT_SID` があってもなくても読み取られ、設定されている間は、Admin Dashboard の **プロジェクトに通話の音声を選ばせる** がロックされた状態で表示されます |

Helm では、values の `twilio` の下で設定します。Helm がリリースごとに保存する values に auth token を残さないよう、自分で管理する Secret に入れ、その Secret を `twilio.existingSecret.name` で指定します。

```bash
kubectl create secret generic oneuptime-twilio --namespace oneuptime \
  --from-literal=authToken=YOUR_TWILIO_AUTH_TOKEN
```

```yaml
twilio:
  accountSid: ACXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXX
  usedFor: calls-and-sms
  primaryPhoneNumber: "+14155550100"
  existingSecret:
    name: oneuptime-twilio
```

values ファイルでは電話番号を引用符で囲み、`--set` ではなく `--set-string` で渡してください。引用符がないと `+14155550100` は数値になり、チャートはそれを拒否します。チャートはほかにも、`twilio.accountSid` のない `twilio` の値（`twilio.callVoice` と `twilio.letProjectsChooseCallVoice` を除くすべて。これらは、アカウントを誰が設定しても適用されます）、auth token のない Account SID、`twilio.authToken` と Secret の両方で指定された auth token、音声のいずれでもない `twilio.callVoice`、`true` でも `false` でもない `twilio.letProjectsChooseCallVoice` を拒否します。Terraform では、同じ値を `helm_release` に設定し、auth token は機密の値として渡します。

Docker Compose では、`config.env` で `GLOBAL_TWILIO_` の設定を行い、`npm run start` を実行してコンテナーを作り直します。

OneUptime は起動時に変数を読み取ります。OneUptime が読み取れない電話番号や auth token の欠落など、いずれかが誤っていると、修正されるまでこのアカウントは SMS を送信せず、電話もかけません。どの変数かは、サーバーのログ、**Admin Dashboard > 設定 > 通話とSMS**、`/admin/setup` のチェックリストに表示されます。OneUptime が提供するどの音声も指定していない `GLOBAL_TWILIO_CALL_VOICE` は、電話を止めません。修正されるまで電話はアカウントのデフォルトの音声で話し、同じ 3 か所にこの変数が表示されます。`true` でも `false` でもない `GLOBAL_TWILIO_LET_PROJECTS_CHOOSE_CALL_VOICE` では、修正されるまでどのプロジェクトも音声を選べず、この変数も同じ 3 か所に表示されます。auth token が表示されることはありません。アカウントを変更するには、変数を変更して OneUptime を再起動してください。Admin Dashboard では変更できません。

### Terraform でプロジェクトの設定を管理する

プロジェクトの設定は [Terraform プロバイダー](/docs/terraform/index) の `oneuptime_call_and_sms_config` リソースでもあり、同じ名前のデータソースで読み取れます。Auth Token は機密の値なので、プラン、ログ、出力に表示されることはありません。機密の変数で渡してください。

```hcl
variable "twilio_auth_token" {
  type      = string
  sensitive = true
}

resource "oneuptime_call_and_sms_config" "production" {
  name                        = "Production Twilio"
  used_for                    = "Calls and SMS"
  twilio_account_sid          = "ACXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXX"
  twilio_auth_token           = var.twilio_auth_token
  twilio_primary_phone_number = "+14155550100"
  is_project_default          = true
}
```

- **プロジェクトのデフォルト。** Terraform は `is_project_default = true` のときだけ設定をプロジェクトのデフォルトにします。省略すると Terraform は `false` を送るため、ダッシュボードとは違い、プロジェクトの最初の設定はデフォルトになりません。メッセージの種類ごとに 1 つの設定にだけ指定してください。`used_for` が同じ 2 つの設定の両方に指定すると、apply のたびにデフォルトを奪い合います。`is_project_default_for_sms` と `is_project_default_for_calls` は OneUptime が設定し、Terraform は読み取るだけです。
- **電話番号。** 各番号は `+` と国番号を付けて書いてください。数字の間のスペース、ハイフン、ピリオド、括弧は使えます。OneUptime は `+1 415 555 0100` を `+14155550100` として保存し、Terraform はそれを書いた番号と同じものとして読むため、plan に変更は表示されません。
- **API キー。** Terraform が使うキーは、設定の作成と編集に加えて、Auth Token を読める必要があります: **プロジェクト所有者**、**プロジェクト管理者**、またはカスタムロールの **Read Call and SMS** です。読めないキーでは設定の読み取りが失敗し、エラーにトークンを読める人が示されます。
- **参照。** ステータスページの `call_sms_config_id` と着信ポリシーの `project_call_sms_config_id` には、設定の `id` を指定します。

### 通話と SMS で番号を分ける

Twilio の番号には、通話と SMS の両方ができるものと、どちらか一方しかできないものがあり、1 つの番号で両方をこなせない国もあります。そうした国では、国内番号が音声専用で、SMS には携帯番号が必要なことがあります。プロジェクトの設定でもインストール全体の設定でも、 **その他の項目** で SMS 用の番号を指定できます。

| 項目 | その番号から送られるもの |
| --- | --- |
| **Twilio プライマリ電話番号** | 通話。SMS 用の番号を指定していない間は SMS も |
| **Twilio セカンダリ電話番号** | 各番号の国の受信者への通話。SMS 用の番号を指定していない間は SMS も |
| **Twilio SMS 電話番号** | 指定すると、すべての SMS。受信者の国の番号から、なければ最初の番号から送られます |

お使いの番号が通話しかできない場合は、その番号を **Twilio プライマリ電話番号** のままにし、携帯番号など SMS を送れる番号を **Twilio SMS 電話番号** に入力します。SMS 用の番号を指定すると、ほかの番号からは SMS が送られなくなるので、SMS を送るすべての番号を指定してください。

SMS 用の番号を指定していない設定では、これまでどおり SMS は通話と同じ番号から送られます。 **テスト SMS を送信** と **テスト通話を発信** は、同じ受信者への本物の SMS や通話が使う番号から送られます。Twilio がエラー 21606 で SMS を拒否した場合、その番号は SMS を送れません。SMS を送れる番号を **Twilio SMS 電話番号** に追加してください。

> [!NOTE]
> SMS を送れる番号や、送信者を先に登録する必要があるかどうかは国によって異なります。登録が必要な国では、未登録の番号から送った SMS がブロックされたり、スパムとして扱われたりすることがあります。番号を使い始める前に、送信先の各国について [Twilio の SMS ガイドライン](https://www.twilio.com/en-us/guidelines/sms) を確認してください。

### SMS だけ、または通話だけに使うアカウント

SMS だけ、または通話だけに使うアカウントには、もう一方のための番号は要りません。 **このアカウントの用途** でその用途を選ぶと、フォームはその用途に必要な番号だけを求めます。

| 用途 | 必要な番号 | 送らないもの |
| --- | --- | --- |
| **通話と SMS** | **Twilio プライマリ電話番号** | なし |
| **SMS のみ** | **Twilio SMS 電話番号** | 通話 |
| **通話のみ** | **Twilio プライマリ電話番号** | SMS |

プロジェクトには SMS のデフォルトと通話のデフォルトがあり、設定は自分が送るもののデフォルトになります。設定の行メニューで **SMS のプロジェクトのデフォルトに設定** または **通話のプロジェクトのデフォルトに設定** を選ぶと、その設定は自分が送るもののデフォルトになり、もう一方のデフォルトはそのまま残ります。そのため、**SMS のみ** の設定と **通話のみ** の設定を両方ともデフォルトにできます。**通話と SMS** の設定は両方を引き受けます。**プロジェクトのデフォルト** 列には各設定が何のデフォルトかが表示され、行メニューの **プロジェクトのデフォルトとしての使用をやめる** でそれを解除できます。

どのデフォルトも送らないものは、設定がないときと同じように送られます。唯一のデフォルトが **SMS のみ** の間は、プロジェクトのメンバーへの通話はインストール全体の設定から発信されます。どの設定からもメッセージを送れないときは、そのメッセージのログに、プロジェクトの設定がそれには使われないことと、それを変更できる人が示されます。

ステータスページで選べるのは、SMS を送る設定だけです。 **テスト SMS を送信** と **テスト通話を発信** は、その設定が送るものについてだけ表示されます。既存の設定はすべて、これまでどおり **通話と SMS** に使われます。API と Terraform では、この選択は `usedFor` フィールドで、選んだ用途に必要な番号がない設定は拒否されます。

### 通話で使われる音声

通話では、Twilio アカウントがデフォルトで使う音声が使われます。Twilio Console で別の音声を選んでいなければ、Twilio の無料の Basic 音声です。Twilio によると Basic 音声は本番環境での使用を想定していないため、各アカウントでは代わりに次のニューラル音声のいずれかを使えます。インストール全体のアカウントの音声は **Admin Dashboard > 設定 > 通話とSMS** の **通話の音声** カードで、プロジェクトの設定の音声は **その他の項目** にある **通話の音声** で選びます。インストール全体のアカウントの音声をコードから設定するには、`GLOBAL_TWILIO_CALL_VOICE`（Helm では `twilio.callVoice`）を使います。詳しくは [環境変数でインストール全体のアカウントを設定する](#環境変数でインストール全体のアカウントを設定する) を参照してください。

| 音声 | 提供元 | 聞こえ方 |
| --- | --- | --- |
| `Polly.Joanna-Neural` | Amazon Polly | アメリカ英語、女性の声 |
| `Polly.Matthew-Neural` | Amazon Polly | アメリカ英語、男性の声 |
| `Polly.Amy-Neural` | Amazon Polly | イギリス英語、女性の声 |
| `Polly.Brian-Neural` | Amazon Polly | イギリス英語、男性の声 |
| `Google.en-US-Neural2-F` | Google | アメリカ英語、女性の声 |
| `Google.en-US-Neural2-J` | Google | アメリカ英語、男性の声 |

このアカウントを通るすべての電話が、この音声で話します。対象は、オンコールの呼び出しと押したキーへの応答、留守番電話に残すメッセージ、確認コード、 **テスト通話を発信**、着信ポリシーの挨拶です。これらの音声では、`INC-42` のような番号は SSML で 1 文字ずつ読み上げられ、ほかの音声に渡されるスペース区切りの文字より自然に聞こえます。これらの音声の料金は、電話をかけるアカウントに Twilio が請求します。2026 年 11 月時点で 100 文字ごとに $0.0032 で、どの言語でも、呼び出しの電話 1 件あたり 3 米セント未満です。 [Twilio の音声通話の料金](https://www.twilio.com/en-us/voice/pricing/us) を参照してください。アカウントのデフォルトの音声のままにするには、 **通話の音声** を空のままにします。API と Terraform では、音声は `twilioCallVoice` フィールドで、表にない音声は拒否されます。

#### ほかの言語での電話

アカウントが上の音声のいずれかで話す場合、OneUptime をほかの言語で使っている人へのオンコールの呼び出しの電話は、その言語で話します。言葉はその言語で書かれ、その言語の音声が読み上げます。アカウントの音声が女性の声ならその言語の女性の声、男性の声なら男性の声です。キーを押すよう求める案内、キーが押されなかったときに繰り返される内容、誤ったキーへの応答、各キーへの応答はすべてその言語で、キーは 1 と 2 のままです。使われる音声は次のとおりで、Twilio のニューラル音声の一覧から選び、2026 年 11 月 27 日に確認しました。料金は上の音声と同じです。

| 言語 | 女性の声 | 男性の声 |
| --- | --- | --- |
| ドイツ語 | `Polly.Vicki-Neural` | `Polly.Daniel-Neural` |
| フランス語 | `Polly.Lea-Neural` | `Polly.Remi-Neural` |
| スペイン語 | `Polly.Lucia-Neural` | `Polly.Sergio-Neural` |
| イタリア語 | `Polly.Bianca-Neural` | `Polly.Adriano-Neural` |
| ポルトガル語 | `Polly.Camila-Neural` | `Polly.Thiago-Neural` |
| オランダ語 | `Polly.Laura-Neural` | `Google.nl-NL-Wavenet-G` |
| デンマーク語 | `Polly.Sofie-Neural` | `Google.da-DK-Wavenet-G` |
| ノルウェー語 | `Polly.Ida-Neural` | `Google.nb-NO-Wavenet-G` |
| スウェーデン語 | `Polly.Elin-Neural` | `Google.sv-SE-Wavenet-G` |
| ロシア語 | `Google.ru-RU-Wavenet-A` | `Google.ru-RU-Wavenet-B` |
| 日本語 | `Polly.Kazuha-Neural` | `Polly.Takumi-Neural` |
| 韓国語 | `Polly.Seoyeon-Neural` | `Google.ko-KR-Neural2-C` |
| 簡体字中国語 | `Polly.Zhiyu-Neural` | `Google.cmn-CN-Wavenet-B` |
| 繁体字中国語 | `Google.cmn-TW-Wavenet-A` | `Google.cmn-TW-Wavenet-B` |
| ヒンディー語 | `Polly.Kajal-Neural` | `Google.hi-IN-Neural2-B` |
| アラビア語 | `Google.ar-XA-Wavenet-A` | `Google.ar-XA-Wavenet-B` |
| ペルシア語 | なし: 電話は英語です | なし: 電話は英語です |

Amazon Polly にも Google にもペルシア語の音声はないため、ペルシア語で OneUptime を使っている人への電話は英語になります。デフォルトの音声のままのアカウントを通る電話も、その音声が英語しか話さないため、すべて英語です。通話のログには、電話が話した内容が、話した言語のまま残ります。電話番号を確認する電話も、その番号の持ち主の言語で話します。コードを 1 桁ずつ、桁ごとに間を置いて、3 回読み上げます。 **テスト通話を発信** と、 **Admin Dashboard > 設定 > 通話とSMS** のテスト通話も同様で、送信した人の言語で話します。着信ポリシーの挨拶は、そのチームが書いたとする言語で、アカウントの音声と同じ種類のその言語の音声が読み上げます。詳しくは [あなたの言語でのメッセージ](/docs/on-call/incoming-call-policy#あなたの言語でのメッセージ) を参照してください。独自の [SMS・通話ゲートウェイ](/docs/self-hosted/sms-and-call-gateway) を通る場合、通話には英語とその人の言語（ペルシア語を含む）の両方で言葉が渡され、音声はゲートウェイが選びます。

#### 独自の音声を選ぶプロジェクト

セルフホストのインストールでは、マスター管理者が、インストール全体のアカウントを通る通話の音声を各プロジェクトに選ばせることができます。 **Admin Dashboard > 設定 > 通話とSMS** の **プロジェクトの通話の音声** カードで **プロジェクトに通話の音声を選ばせる** をオンにしてください。その後、 **プロジェクト所有者** または **プロジェクト管理者** が、 **プロジェクト設定 > 通知 > 通知チャネル** の **その他の設定** にある **通話の音声** カードで音声を選びます。音声を選ばないプロジェクトは、インストールの音声で話します。各プロジェクトの音声の料金は Twilio がインストール全体のアカウントに請求するため、このスイッチは最初はオフで、オフにするとすべてのプロジェクトがインストールの音声に戻ります。OneUptime Cloud ではこの機能は提供されません。プロジェクト独自の設定で音声を選んでください。API では、音声はプロジェクトの `callVoice` フィールドで、スイッチがオフの間は拒否されます。スイッチをコードから設定するには、`GLOBAL_TWILIO_LET_PROJECTS_CHOOSE_CALL_VOICE`（Helm では `twilio.letProjectsChooseCallVoice`）を `true` または `false` に設定します。設定されている間、スイッチは変数名とともにロックされた状態で表示され、変数でしか変更できません。

### オンコール通話の留守番電話

Twilio にとって、留守番電話が応答した電話は、人が応答した電話と同じく応答ありです。そのため各オンコールの電話は、応答したのが人か留守番電話かを、 [留守番電話の検出](https://www.twilio.com/docs/voice/answering-machine-detection) でバックグラウンドで Twilio に確認します。電話に出た人には、呼び出しの内容がすぐに聞こえます。留守番電話が応答した電話は、呼び出し音が鳴り続けた電話と同じく応答なしとして扱われ、呼び出しは不在着信のときと同じように続きます。応答メッセージが終わると、OneUptime は電話の内容を短いメッセージとして残します。メッセージを残したかどうかは通話のログに示され、インシデントのフィードにも示されます: "Nitin Kumar did not answer the phone call from on-call policy Payments at Level 1 of 3. It went to voicemail, and a message was left."

Twilio は、確認した応答済みの通話ごとに、留守番電話の検出の料金を電話をかけるアカウントに請求します。インストール全体のアカウント、またはプロジェクト独自の設定です。この機能はすべてのプロジェクトでオンです。オフにするには、 **プロジェクト設定 > 通知 > 通知チャネル** の **その他の設定** にある **オンコール通話の留守番電話** をオフにします。留守番電話が応答した電話は、以前と同じく応答ありとして扱われます。 **テスト通話を発信** と着信は確認されません。通話の結果と同じく、Twilio がサーバーに到達できる必要があります。次のセクションを参照してください。

## 3. ネットワークアクセスを設定する

送信は外向きのアクセスだけで動きます。配信状況の更新、通話の結果、キーパッドでの確認応答、着信には、Twilio からサーバーへの到達が必要です。

```mermaid title="外向きの送信と内向きのコールバック"
sequenceDiagram
    participant O as OneUptime
    participant T as Twilio
    participant P as 対応者の電話
    O->>T: SMS を送信、<br/>または通話を開始
    T->>P: SMS または音声通話
    T-->>O: SMS の配信ステータスの<br/>コールバック
    P->>T: 1 を押して確認応答
    T-->>O: キーパッド入力の<br/>コールバック
```

プライベートなデプロイでは、SMS と通話を送るために DNS の名前解決と、Twilio への TCP 443 経由の外向き HTTPS が必要です。Twilio は API のアドレスが動的なため、`*.twilio.com` への外向き HTTPS を許可するよう推奨しています。[Twilio の IP アドレス](https://help.twilio.com/articles/115015934048-All-About-Twilio-IP-Addresses)を参照してください。これは Kubernetes の NetworkPolicy や外部のファイアウォールも含め、OneUptime アプリケーションのワークロードの外向き通信に適用します。

内向きのアクセスが必要かどうかは機能によります。

| 機能 | Twilio から OneUptime への到達が必要か |
| --- | --- |
| SMS の送信 | いいえ。ただし配信ステータスの更新にはコールバックが必要です。 |
| 単純なテスト用の音声通話 | いいえ。OneUptime は読み上げの指示を外向きの API リクエストに含めて送ります。 |
| オンコールの電話に応答があったかどうか | はい。Twilio が各通話の終わり方と、応答したのが人か留守番電話かを知らせるので、応答がなかったことをインシデントのフィードで伝えられます。なくても電話は発信されます。 |
| 1 を押してオンコールのアラートに確認応答する | はい。Twilio がキーパッド入力を OneUptime に送ります。 |
| 着信ポリシー | はい。Twilio が通話の指示を要求し、発信の結果を報告します。 |

外部から見たパスは次のとおりで、OneUptime の Nginx ゲートウェイを通ります。プレースホルダーは通知ごとに異なります。

| メソッド | パス | 用途 |
| --- | --- | --- |
| POST | `/notification/sms/status-callback/:smsLogId/:token` | SMS の配信ステータス |
| POST | `/notification/call/status-callback/:callLogId/:token` | 通話の結果 |
| POST | `/notification/call/amd-callback/:callLogId/:token` | オンコールの電話に応答したのが人か留守番電話か |
| POST | `/api/user-notification-log-timeline/call/gather-input/:itemId?token=...` | キーパッドでの確認応答 |
| POST | `/notification/incoming-call/voice` | 任意: 着信の指示 |
| POST | `/notification/incoming-call/dial-status/:callLogId/:callLogItemId` | 任意: 着信のルーティング結果 |

SMS、通話の結果、確認応答の URL は OneUptime が自動で生成します。そのトークンを固定の Webhook URL に置き換えないでください。着信については [着信ポリシー](/docs/on-call/incoming-call-policy)の手順に従ってください。番号を割り当てると、その番号の Webhook が設定されます。

Twilio は [公開されていて到達できる Webhook URL](https://www.twilio.com/docs/usage/webhooks/webhooks-overview) を必要とします。公的に信頼された TLS 証明書を使い、プロキシを通しても元のホスト、プロトコル、パス、クエリパラメーター、本文、 `X-Twilio-Signature` ヘッダーを保ってください。表のすべてのコールバックは Twilio の署名を確認します。署名は、SMS を送信した、または通話を発信した Twilio アカウントの Auth Token で作られます。そのアカウントは、プロジェクトの Twilio 設定か、インストール全体のアカウントです。SMS の配信、通話の結果、留守番電話の各コールバックは URL のトークンも確認し、キーパッドでの確認応答はクエリの署名付きトークンも確認します。署名はリクエストが Twilio から来たことを示し、トークンはどの SMS や通話についてのリクエストかを示します。署名が一致しないコールバックは 403 で拒否され、何も変更しません。トークンを共有のログやスクリーンショットに含めないでください。[Twilio の Webhook のセキュリティ](https://www.twilio.com/docs/usage/webhooks/webhooks-security)を参照してください。

> [!IMPORTANT]
> Twilio は、呼び出す URL そのものと、送信するすべてのパラメーターに署名します。そのため、途中でプロキシが変更したコールバックを OneUptime は拒否し、SMS の配信ステータス、通話の結果、キーパッドでの確認応答が更新されなくなります。Twilio と OneUptime の間のすべてのプロキシが、パス、クエリ文字列、本文、 `X-Twilio-Signature` ヘッダーを変更せず、リダイレクトもせずに渡していることを確認してください。OneUptime は、 `HOST` と `HTTP_PROTOCOL` から生成される URL と、リクエストの `Host` 、 `X-Forwarded-Host` 、 `X-Forwarded-Proto` ヘッダーが示す URL の両方で署名を確認します。どちらか一方が Twilio の呼び出した公開 URL であれば十分です。拒否したコールバックごとに、サーバーのログには `Twilio callback refused` で始まり理由を示す行が記録されます。トークンや Auth Token は含まれません。

### プライベートなデプロイからコールバックを公開する

:::steps
1. OneUptime のホスト名 (例: `oneuptime.example.com`) の DNS を公開し、インターネットに面したリバースプロキシかロードバランサーを指すようにします。内向きの TCP 443 を許可し、完全なチェーンを持つ公的に信頼された証明書を設定します。プライベート IP、内部専用の DNS、管理者の VPN 接続では、Twilio は接続できません。
2. そのゲートウェイに、OneUptime のプライベートな ingress へのネットワーク経路を用意します。直接でも、自社のサイト間 VPN やプライベートリンク経由でもかまいません。アップストリームのサービスのポートを許可します。Kubernetes の `ClusterIP` サービスには、到達可能な ingress か、ゲートウェイからの別の経路が必要です。データベースなどの内部サービスは非公開のままにします。
3. 上の表のうち、使うコールバックのパスだけを公開します。外部の `/notification` プレフィックスをアプリケーションに対応付ける OneUptime の Nginx ゲートウェイを通して転送してください。キーパッドのルートでは `/api` を残します。HTTP メソッドとリクエストのデータを保ち、別の URL にリダイレクトしないでください。公開用の `Host` を保ち、プロキシで公開ホストと HTTPS スキームの信頼された転送ヘッダーを設定します。
4. これらのルートを、ブラウザーの SSO、CAPTCHA、プロキシのログインページの対象から外します。OneUptime のコールバック認証は有効のままにします。プライベートなオリジンへのアクセスは、ゲートウェイと許可された内部クライアントに限ります。
5. Docker Compose の `config.env` に `HOST=oneuptime.example.com` と `HTTP_PROTOCOL=https` を、Helm の values には `host: oneuptime.example.com` と `httpProtocol: https` を設定します。デプロイの変更を適用し、アプリケーションの再起動を待ちます。これらの設定は URL を生成するだけで、DNS、証明書、ファイアウォールのルールは作りません。OneUptime には Twilio のコールバック専用のホスト名の設定はありません。ホスト名が変わったら、既存の Twilio の電話番号の Webhook も更新してください。
:::

ダッシュボードはプライベートな ingress のままにしておけます。スプリット DNS を使えば、社員は社内ネットワークや VPN 経由で同じホスト名をその ingress に解決し、Twilio はゲートウェイに解決します。どちらの経路でも、そのホスト名に有効な証明書を提供してください。OneUptime の [プライベートネットワークアクセスの設定](/docs/self-hosted/private-network-access) は内部サービスへの外向きのリクエストを制御するもので、`ALLOW_PRIVATE_NETWORK_WEBHOOKS` は内向きのエンドポイントを公開しません。

### IP の制限と、内向きのアクセスがないデプロイ

Twilio の通常の Webhook の送信元アドレスは変わるため、SIP やメディアの IP 範囲をコールバックの許可リストに使わないでください。対象となる Twilio のエディションでは [Static Proxy for Webhooks](https://www.twilio.com/docs/iam/twilio-editions/twilio-static-proxy) を利用できます。自分のエディションが対象か、どの製品に対応しているかを確認し、Twilio が現在公開している範囲でファイアウォールを設定してください。利用する場合も、コールバックの検証は続けます。

> [!WARNING]
> ポリシーで内向きの接続が禁止されている場合、SMS の送信と単純なインラインの音声再生は外向きの HTTPS で動きます。SMS の配信状況の更新、通話の結果、キーパッドでの確認応答、着信のルーティングは、到達できるコールバックがなければ動きません。完全に切り離されたインストールでは Twilio を使えません。

開発では、Twilio の [Webhook のテストガイド](https://www.twilio.com/docs/usage/webhooks/webhook-testing)で公開トンネルの使い方が説明されています。必要なルートだけを許可するプロキシに転送し、得られたホスト名を上記のように設定し、テストが終わったら停止してください。トンネルでも内向きのアクセスは開かれます。

## 4. 配信とコールバックを別々にテストする

:::steps
1. 社内ネットワークと VPN の外から、コールバックのホスト名が公開ゲートウェイに解決され、有効な TLS 証明書を返すことを確認します。ブラウザーからの GET では、これらの POST のコールバックは確認できません。
2. プロジェクトの Twilio の設定で **テスト SMS を送信** と **テスト通話を発信** を使い、送信先の電話で受信を確認します。どちらにも Twilio の設定を追加する権限が必要です。 **プロジェクト所有者**、 **プロジェクト管理者**、またはカスタムロールの **Create Call and SMS** と **Read Call and SMS** です。
3. ユーザーの確認済みの SMS や通話の連絡先と通知ルールを設定してから、管理されたオンコールのアラートを発生させます。1 を押し、OneUptime で確認応答されたことを確かめます。着信ポリシーを使う場合は、設定した番号に電話をかけ、ルーティングと通話ログを確認します。
4. OneUptime の [通知ログ](/docs/notifications/notification-logs) と Twilio のメッセージログで SMS の配信ステータスを確認します。送信が受け付けられても配信の証明にはなりません。[Twilio はその後のステータスの変化をコールバックで報告します](https://www.twilio.com/docs/messaging/guides/track-outbound-message-status)。
:::

| 症状 | 確認する場所 |
| --- | --- |
| 何も送信されない | 認証情報、番号の機能、アカウントの制限、外向きの接続。 |
| Twilio がエラー 21606 で SMS を拒否する | その番号は SMS を送れません。SMS を送れる番号を **Twilio SMS 電話番号** に追加してください。詳しくは [通話と SMS で番号を分ける](#通話と-sms-で番号を分ける) を参照してください。 |
| 通話や SMS がプロジェクトのものとは別のアカウントから送られる | どの設定もそれらのプロジェクトのデフォルトになっていません。**プロジェクトのデフォルト** 列に各設定が何のデフォルトかが表示されます。詳しくは [SMS だけ、または通話だけに使うアカウント](#sms-だけまたは通話だけに使うアカウント) を参照してください。 |
| SMS や通話は届くが、ステータスや確認応答が更新されない | コールバックの URL と公開 ingress のログ。Twilio の [HTTP 取得エラーのガイド](https://www.twilio.com/docs/api/errors/11200)は、到達できないコールバック、TLS の問題、HTTP エラーの診断に役立ちます。403 は OneUptime がコールバックを拒否したことを意味します。理由は、サーバーのログの `Twilio callback refused` で始まる行に示されます。 |

テスト通話が成功しただけでは、コールバックに到達できることの確認にはなりません。

### When a project's configuration stops sending

SMS and calls to a project's members go through its default configuration and never fall back to the installation-wide account, so a configuration whose Twilio account refuses them, for example after its **Auth Token** was rotated or the account was suspended, stops them. OneUptime keeps how the messages sent through each project configuration went, and says when it stops working:

- The **ステータス** column of the **Twilio 設定** table says **失敗中**, since when, and what stopped: SMS, calls or both. For a Twilio error OneUptime knows, it says what the error means and what to do, and Twilio's own words and error code are under **詳細**. Only a **プロジェクト所有者**, a **プロジェクト管理者**, or someone with **Read Call and SMS** in a custom role sees the column.
- **セットアップのヘルス** lists the configuration under **呼び出しが届きません**, and **Open Twilio Config** opens its table.
- The project's owners get one email each time it starts failing.
- The panels that say whether pages can reach the project's members by SMS or call, such as the on-call guided setup, say they cannot, on OneUptime Cloud too.

A refusal of one recipient, such as a number that does not exist (Twilio error 21211), says nothing about the configuration and leaves it as it is. Twilio asking to slow down, an error on Twilio's side, or no answer from Twilio at all marks it failing only once that has lasted 15 minutes. The next SMS or call that goes out through it, a test included, clears all of this, and so does saving its account, Auth Token, numbers or what it is used for.

## 5. チームメンバーの電話番号を確認する

SMS や通話用の電話番号を追加すると、すぐに確認コードが送信され、確認ダイアログが開きます。ダイアログにはコードを送信した時刻と有効期限が表示され、求められれば新しいコードを送りますが、1 分に 1 回までです。確認の前に何かを再送する必要はありません。

コードを送れないときは、送ったと表示するのではなく、その理由を示します。たとえば、プロジェクトのデフォルトの設定も上記のインストール全体の設定もない間は、Twilio アカウントが設定されていないと表示されます。最初のコードを送れなかった番号は追加されず、Twilio が送信先の国を拒否したなど、その理由がフォームに表示されます。

SMS で確認した番号は、2 つ目のコードなしで通話用にも確認済みになります。通話での確認では SMS は確認されません。固定電話のように通話を受けられる番号でも、テキストメッセージを受け取れるとは限らないからです。Twilio がコードを受け付けたのに届かない場合は、プロジェクトの SMS ログにその配信ステータスが表示されます。

コードを送る SMS は、通話と同じく、その人が OneUptime を使っている言語で書かれ、コードは末尾に普通の数字で入ります。どの言語でも 1 通の SMS に収まります。ラテン文字で書かれた SMS は GSM-7 のアルファベットで送られるため、スペイン語の ó など一部のアクセントは省かれ、ロシア語や日本語などほかの文字の SMS は Unicode で送られます。

マスター管理者は、 **プロジェクト所有者** または **プロジェクト管理者** がチームメイトのために追加した SMS または通話の番号に、持ち主が確認する前でも呼び出しが届くようにできます。 **Admin Dashboard > 設定 > 通話とSMS** の **その他の設定** にある **管理者追加の電話番号認証** カードで **認証前でも管理者が追加した電話番号へのオンコール呼び出しを許可する** をオンにしてください。そうすると、そのような番号を追加してもコードは送られず、その人の 私への連絡方法 のステップに確認を待たずに入れることができ、その人が確認するまで未確認と表示されます。 [チームメイトのルール](/docs/notifications/on-call-rules#チームメイトのルール) を参照してください。このスイッチは最初はオフで、オフの間は、持ち主が確認した番号にしか呼び出しは届きません。OneUptime Cloud ではこの機能は提供されません。

## 次のステップ

:::cards
- [着信ポリシー](/docs/on-call/incoming-call-policy): Twilio の番号を通じて、発信者がオンコールのエンジニアにつながるようにします。
- [エスカレーションルール](/docs/on-call/escalation-rules): 各レベルで誰に、SMS、通話などのどの方法で通知するかを決めます。
- [SMS・通話ゲートウェイ](/docs/self-hosted/sms-and-call-gateway): Twilio の代わりに独自のプロバイダーを通じて SMS と通話を送信します。
- [SMTP](/docs/emails/smtp): メールも自分のメールサーバーから送信します。
- [プライベートネットワークアクセス](/docs/self-hosted/private-network-access): ワークフローと Webhook から社内ツールに到達できるようにします。
- [通知配信メトリクス](/docs/self-hosted/notification-delivery-metrics): Twilio と電話に届いた SMS と通話の数を測定します。
:::
