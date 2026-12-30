# Active Directory

ドメインコントローラーやそのサービスが止まったとき、ドメインコントローラーどうしがディレクトリをコピーしなくなったとき、誰かがドメインを乗っ取ろうとしたときに、それを知ることができます。ドメインコントローラーでは、ほかの Windows ホストと同じコレクターが動きます。OneUptime の既定の設定は、ドメインコントローラーにしかないものも読み取るため、設定を書く必要はありません。

:::cards
- [OneUptime が知らせること](#oneuptime-が知らせること): ドメインで起こる障害と、それを知らせるアラート、モニター、ルール。
- [設定する](#設定する): 6 つの手順。最初はコレクターです。
- [ネットワークから確認する](#ネットワークから確認する): ディレクトリのポート、証明書、DNS レコード、時計。
- [試してみる](#試してみる): あなたのドメインで動くことを示す 3 つの小さなテスト。
:::

## OneUptime が知らせること

| 起こること | 知らせるもの |
| --- | --- |
| ドメインコントローラーが停止する、またはディスクがいっぱいになる | アラート **Host Stopped Reporting** と **High Filesystem Usage** |
| Active Directory Domain Services、Kerberos、DNS、Netlogon などのサービスが止まる | アラート **Windows Service Stopped** |
| ドメインコントローラーどうしがディレクトリやグループポリシーをコピーしなくなる | [記録されたエラーについてのアラート](#レプリケーションの失敗をアラートで知る) |
| ディレクトリが接続を受け付けない、証明書の期限が切れる、DNS レコードがなくなる、時計がずれる | [ネットワークから確認するモニター](#ネットワークから確認する) |
| 誰かがパスワードを推測する、パスワードハッシュをコピーする、管理者グループ、グループポリシー、信頼関係を変更する | [セキュリティルール](#セキュリティルールを有効にする) |

> [!NOTE]
> OneUptime は、ドメインコントローラーのイベントとカウンターを Microsoft の文書のとおりに読み取ります。頼りにする前に、自分のドメインで[試してください](#試してみる)。

## 始める前に

- Windows Server 2019 以降のドメインコントローラー、それぞれの管理者権限、そこから OneUptime の URL への送信 HTTPS。
- [Windows が記録する内容](#windows-が記録する内容を決める)をグループポリシーで決めている場合は、ドメインコントローラーのグループポリシーを編集する権限。
- [ネットワークからの確認](#ネットワークから確認する)には、同じネットワークにある[カスタムプローブ](/docs/probe/custom-probe)。

## 設定する

:::steps
### ドメインコントローラーを追加する

**製品 → インフラストラクチャ → ホスト** を開き、**ホストを追加** を選んで **Windows** を選択します。表示されたコマンドを、各ドメインコントローラーで、管理者として実行した PowerShell で実行します。オプションは [ホストを追加する](/docs/telemetry/hosts#ホストを追加する) で説明しています。

各ドメインコントローラーは **ホスト** に表示されます。どの Windows ホストも送信するものに加えて、イベントログ Directory Service、DFS Replication、DNS Server のエラーと警告、そしてディレクトリの 5 つの数値を送信します。LDAP セッション、1 秒あたりのバインドと検索、最後に成功したバインドの所要時間、待機中のレプリケーション操作です。

### ダッシュボードを開く

**製品 → ダッシュボード** を開き、**ダッシュボードを作成** をクリックして **Active Directory Dashboard** を選びます。ドメインコントローラーを並べて表示します。上の数値、ディレクトリのサービスが動いているか、記録されたエラー、アカウント、グループ、ポリシーを変更した人です。

### アラートを有効にする

**ホスト** でドメインコントローラーを 1 つ開き、その **推奨事項** を開きます。**フリート全体（すべてのホスト）** を選び、**Host Stopped Reporting**、**High Filesystem Usage**、**Windows Service Stopped** を選択して作成します。どれも、後から追加するホストも含めて、すべてのホストに対する 1 つのモニターです。

**Windows Service Stopped** は、Windows とともに起動するサービスを監視します。ディレクトリのサービスのうちどれが該当するかは、ドメインコントローラーで次を実行するとわかります。

```powershell
Get-Service NTDS, Kdc, DNS, DFSR, Netlogon, W32Time, ADWS | Format-Table Name, StartType, Status
```

### レプリケーションの失敗をアラートで知る

ほかのドメインコントローラーからコピーできないドメインコントローラーは、次のいずれかのイベントをイベントログに書き込みます。

```text
1311 OR 1388 OR 1864 OR 1925 OR 1988 OR 2042 OR 2087 OR 2088 OR 2213 OR 4012
```

[ログモニター](/docs/monitor/logs-monitor) でアラートを受け取ります。

1. **モニター** に移動し、**モニターを作成** をクリックします。**その他のモニターの種類** をクリックし、**ログ** を選んで名前を入力します。
2. **メッセージが現れる** を選び、**メッセージに含む語句** は空のままにします。
3. **その他の項目** を開きます。**属性でフィルター** に属性 `winlog.event_id` を追加し、**に一致する** を選んで、上の行を貼り付けます。同じように `winlog.channel` を追加し、`Directory Service OR DFS Replication` を入力します。DNS サーバーにも別の `4012` があるためです。**グループ化する属性** に `resource.host.name` を追加します。
4. **アラートする条件** では **より多い** `0` のままにし、**時間枠** を **過去 24 時間** にします。
5. **どうなるか** では **アラートを作成** のままにし、アラートのタイトルを `Active Directory replication fails on {{resource.host.name}}` にします。

アラートはドメインコントローラーごとに開き、これらのイベントが 1 日記録されなければ解決します。何が失敗したかはイベントの本文に書かれており、[原因の見つけ方](https://learn.microsoft.com/en-us/windows-server/identity/ad-ds/manage/troubleshoot/troubleshooting-active-directory-replication-problems) は Microsoft が説明しています。`2213` と `4012` は、グループポリシーをコピーする DFS Replication のイベントです。

### セキュリティルールを有効にする

**製品 → セキュリティイベント → 概要** で **おすすめをオンにする** をクリックします。OneUptime はホストのログからセキュリティイベントを見つけるようになり、誰かがパスワードを推測すると知らせます。残りは、**検出 → ルールライブラリ** を開いて `Windows` を検索し、必要なルールの **追加** をクリックします。ドメインに関するルールは次のとおりです。

| ルール | 知らせること |
| --- | --- |
| **Password hashes of a Windows domain requested** | ドメインコントローラーどうしがするように、誰かがすべてのパスワードハッシュのコピーを要求した (DCSync) |
| **Crackable Kerberos tickets requested for many services** | サービスアカウントのパスワードを解読できるチケットを、誰かが集めている (Kerberoasting) |
| **Group policy of a Windows domain changed** | 誰かがグループポリシーを作成、変更、削除、またはリンクした |
| **Windows account policy changed** | 誰かがパスワードまたはアカウントのロックの規則を変更した |
| **Trust of a Windows domain changed** | 誰かが別のドメインとの信頼関係を追加、変更、または削除した |
| **Windows auditing turned off** | 誰かが、Windows が記録するものの一部を無効にした |
| **Member added to a Windows administrators group** | 誰かが管理者になった |
| **Windows account locked out** | 誤ったパスワードが多すぎてアカウントがロックされた |
| **Windows event log cleared** | 誰かが Security または System のログを消去した |

### Windows が記録する内容を決める

ルールは、Windows が各ドメインコントローラーの Security ログに書き込む内容を読み取ります。ルールに必要な設定のうち 2 つは、Windows Server では無効になっています。ディレクトリの変更と、失敗した Kerberos サインインです。ドメインコントローラーでだけ意味のある 4 つの設定を、管理者として実行した PowerShell で有効にします。

```powershell
auditpol /set /subcategory:"{0CCE923B-69AE-11D9-BED3-505054503030}","{0CCE923C-69AE-11D9-BED3-505054503030}","{0CCE9240-69AE-11D9-BED3-505054503030}" /success:enable
auditpol /set /subcategory:"{0CCE9242-69AE-11D9-BED3-505054503030}" /failure:enable
```

ドメインコントローラーの監査ポリシーの詳細な構成をグループポリシーで決めている場合、またはそうしたい場合は、代わりにそこで、**Computer Configuration → Policies → Windows Settings → Security Settings → Advanced Audit Policy Configuration** で設定します。その場合、Windows は [グループポリシーで指定したものだけ](https://learn.microsoft.com/en-us/previous-versions/windows/it-pro/windows-10/security/threat-protection/auditing/advanced-security-auditing-faq) を記録するため、ルールが読み取るものをすべて指定してください。

| カテゴリ | 設定と、それぞれが記録すべきもの |
| --- | --- |
| Account Logon | Kerberos Authentication Service: 失敗。Kerberos Service Ticket Operations: 成功 |
| Account Management | Security Group Management: 成功。User Account Management: 成功と失敗 |
| DS Access | Directory Service Access: 成功。Directory Service Changes: 成功 |
| Logon/Logoff | Logoff: 成功。Logon: 成功と失敗 |
| Policy Change | Authentication Policy Change: 成功 |

すると Security ログは早くいっぱいになり、いっぱいになると最も古いイベントから上書きされます。さかのぼって調べる場合は、最初の 20 MB より大きくしてください。その大半はドメインコントローラーに残ります。OneUptime は、成功したネットワークサインインとサービスサインインは受け取らず、Kerberos チケットは解読されうるものだけを受け取り、ドメインコントローラーや Microsoft Entra Connect (`MSOL_…`) によるディレクトリのコピーも受け取りません。
:::

## ネットワークから確認する

ドメインコントローラーは、誰も到達できないときでも、内側からは正常に見えることがあります。カスタムプローブで確認する次のモニターを追加します。

| 確認すること | モニター | 入力する内容 |
| --- | --- | --- |
| ディレクトリが応答する | [ポート](/docs/monitor/port-monitor) | `dc01.corp.example.com` とポート `389`。**LDAP の応答を必須にする** をオンにします。ポート `3268` はグローバルカタログ、`88` は Kerberos です |
| LDAP over TLS の証明書が有効で、期限が近くない | [SSL 証明書](/docs/monitor/ssl-certificate-monitor) | `https://dc01.corp.example.com:636`。自分の認証局の証明書では [条件を変更します](/docs/monitor/ssl-certificate-monitor#トラブルシューティング) |
| コンピューターがドメインコントローラーを見つけられる | [DNS](/docs/monitor/dns-monitor) | `_ldap._tcp.dc._msdcs.corp.example.com`、レコードの種類 `SRV`、DNS サーバーとしてドメインコントローラー |
| 時計が合っている | [NTP](/docs/monitor/ntp-monitor) | `dc01.corp.example.com`。既定の条件は 1 秒でアラートを開きます。Kerberos は 5 分ずれるとサインインを拒否します |

## 試してみる

| すること | 起こること |
| --- | --- |
| 管理ツールだけが使う Active Directory Web Services を、1 台のドメインコントローラーで 10 分間止めます。`Stop-Service ADWS`、その後 `Start-Service ADWS` | **Windows Service Stopped** が約 5 分後にアラートを開き、サービスが動くと解決します |
| 空のグループポリシーを作成し、削除します | **Group policy of a Windows domain changed** がケースを開きます |
| 1 台のコンピューターで、テストアカウントとして、5 分以内に 10 回、誤ったパスワードでサインインします | **Brute force from one IP address** がケースを開きます |

## トラブルシューティング

:::details ダッシュボードのディレクトリの数値が空のままです
ドメインコントローラーで、自分で作成したコレクター設定が動いている可能性があります。その場合は、設定に書かれたものだけを読み取ります。OneUptime の既定からコピーするレシーバーは [ホストが収集する内容を変える](/docs/telemetry/hosts#ホストが収集する内容を変える) にあります。既定の設定が動いている場合は [コレクターのログ](/docs/telemetry/hosts#ホストのコレクターを確認する) を確認します。見つからなかったログとカウンターが、起動のたびに書かれています。
:::

:::details 空のグループポリシーでケースが開きませんでした
変更したドメインコントローラーで、作成 (`5137`) と削除 (`5141`) のイベントを探します。

```powershell
Get-WinEvent -FilterHashtable @{ LogName = 'Security'; Id = 5137, 5141 } -MaxEvents 5 | Format-List TimeCreated, Message
```

なければ、グループポリシーのコンテナーに監査エントリがありません。**Active Directory Users and Computers** で **View → Advanced Features** を有効にし、**System → Policies** に、**Everyone**、**Success**、**This object and all descendant objects** のエントリを追加します。[ドメイン全体に対する各クリック](https://learn.microsoft.com/en-us/defender-for-identity/deploy/configure-windows-event-collection#configure-domain-object-auditing) は Microsoft が示しています。
:::

:::details 自社のサービスがディレクトリをコピーし、そのたびにケースが開きます
バックアップやパスワード同期には、ハッシュを読み取る正当な理由があることがあります。**検出 → 検出ルール** でルール **Password hashes of a Windows domain requested** を開き、**Sigma ルール（YAML）** でそのアカウントを除外します。

```yaml
detection:
  selection:
    EventID: 4662
    Properties|contains: 1131f6ad-9c07-11d1-f79f-00c04fc2dcd2
  filter_backup:
    SubjectUserName: svc-backup
  condition: selection and not filter_backup
```
:::

## 次のステップ

:::cards
- [セキュリティイベント](/docs/telemetry/security-events): ドメインコントローラーが記録したものを検索し、自分のルールを書きます。
- [Microsoft Entra ID](/docs/integrations/microsoft-entra-id): ディレクトリのクラウド側のサインインと変更を取り込みます。
- [Microsoft Defender XDR](/docs/integrations/microsoft-defender-xdr): ドメインコントローラーの Defender for Identity のものを含め、そのアラートを取り込みます。
- [ホスト](/docs/telemetry/hosts): ホストが収集する内容を変更し、コレクターの状態を確認します。
:::
