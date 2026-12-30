# エージェントなしのホスト

対象マシンにソフトウェアをインストールすることなく、Linux、FreeBSD、OpenBSD、Windows の各サーバー、SNMP 対応のホストやアプライアンス、ベアメタル BMC を監視します。OneUptime プローブは読み取り専用コマンドを使って各ホストをポーリングし、収集した内容を [OpenTelemetry Collector](/docs/telemetry/hosts) が送信するものと同じ OpenTelemetry メトリクスに変換するため、すべての **ホスト** ページ、ヘルスステータスルール、[ホストモニター](/docs/monitor/host-monitor) テンプレートがそのまま同じように機能します。

:::cards
- [コレクターとプローブの比較](#コレクターとプローブの比較): エージェントなしポーリングと OpenTelemetry Collector を比較します。
- [始める前に](#始める前に): カスタムプローブと最小権限の読み取り専用認証情報を準備します。
- [エージェントなしでホストを追加する](#エージェントなしでホストを追加する): 認証情報プロファイルの作成、接続テスト、フィンガープリントの信頼を行います。
- [トラブルシューティング](#トラブルシューティング): フィンガープリント、認証、権限、到達性のエラーを解決します。
:::

## しくみ

```mermaid
flowchart TB
    OU["OneUptime"] -->|"10 秒ごとに<br/>対象ホストをポーリング"| P["ご利用のプローブ"]
    P -->|"SSH、WinRM、<br/>SNMP または Redfish"| H["Linux、Windows、<br/>SNMP / BMC ホスト"]
    P -->|"HTTPS 経由の<br/>OTLP メトリクス"| OU
    OU --> V["ホストページ、ヘルス<br/>とホストモニター"]
```

10 秒ごとに、プローブは収集対象になったホストと保留中の接続テストを OneUptime に問い合わせます。対象ホストごとに、プローブは構成されたプロトコル経由で読み取り専用クエリを実行し、取得した値を標準の OpenTelemetry メトリクス（`system.*`、`process.*`、`systemd.unit.state`、`windows.service.status`、`hw.*`）に変換して OneUptime にアップロードします。既存のすべてのホストビュー、ヘルスチェック、アラートテンプレートは、コレクターで管理されているホストとまったく同じようにこれらのメトリクスを評価します。

## コレクターとプローブの比較

| | OpenTelemetry Collector | プローブ（このページ） |
| --- | --- | --- |
| ホスト上のソフトウェア | `otelcol-contrib` と `opampsupervisor` | なし |
| CPU、メモリ、ディスク、ネットワーク、プロセス、サービス | 対応 | [プロトコルが読み取る範囲](#各プロトコルが読み取る内容) |
| ベアメタルハードウェア（電源、ファン、温度、RAID） | 非対応 | 対応（Redfish BMC） |
| システムログ、Windows イベントログ、継続的プロファイル | 対応 | 非対応（いつでもコレクターに切り替え可能） |
| 通信の向き | 各ホストからの送信方向 HTTPS | プローブから各ホストへの受信方向 |
| 収集あたりの最大レポートサイズ | 制限なし | 16 MiB |
| 適した用途 | ログや詳細なテレメトリが必要な本番ホスト | 制限の厳しいホスト、Windows サーバー群、レガシーアプライアンス、ベアメタル BMC |

ホストの **設定** ページからいつでも **エージェントなし (プローブ)** と **OpenTelemetry Collector** を切り替えられます。履歴、モニター、ラベル、所有者はそのまま維持されます。

### 各プロトコルが読み取る内容

| | Linux (SSH) | FreeBSD / OpenBSD (SSH) | Windows (WinRM) | SNMP |
| --- | --- | --- | --- | --- |
| CPU、メモリ、スワップ、稼働時間 | はい | はい | はい | はい |
| ロードアベレージ | はい | はい | いいえ | `UCD-SNMP-MIB` がある場合 |
| ファイルシステムの容量 | はい | はい | はい | はい |
| ファイルシステムの inode | はい | はい | いいえ | いいえ |
| ネットワークトラフィック | はい | はい | はい | はい |
| ディスクの読み取りと書き込み | はい | はい | はい | いいえ |
| プロセス数 | 状態別 | 状態別 | 合計 | 合計 |
| 上位プロセス（オンにした場合） | はい | はい | はい | いいえ |
| サービス | systemd ユニット | いいえ | Windows サービス | いいえ |

Redfish はサーバーのハードウェアを読み取り、オペレーティングシステムは読み取りません。SSH と WinRM では、ホストから得られなかったものが理由とともに、接続テストの結果とホストの **設定** ページに表示されます。

## 始める前に

- **ホストに到達できるプローブ。** プライベートネットワーク内にデプロイした [カスタムプローブ](/docs/probe/custom-probe) を使用します。OneUptime Cloud では、共有プローブがホストの認証情報を受け取ることはありません。セルフホスト環境では、インスタンス自身のプローブでも収集できます。
- **使用する各プロトコル用の読み取り専用認証情報。** `root` やドメイン管理者の代わりに、最小権限の専用アカウントを作成します。

:::tabs
@tab Linux / BSD (SSH)
`sudo` 権限を持たない読み取り専用の専用ユーザーを作成し、Ed25519 キーペアの公開鍵を `authorized_keys` に追加したうえで、初回接続時に検証できるようホストの SSH フィンガープリントを控えます。

```bash
sudo useradd --system --create-home --shell /bin/sh oneuptime
sudo -u oneuptime mkdir -p /home/oneuptime/.ssh
sudo -u oneuptime chmod 700 /home/oneuptime/.ssh
# Append your public key to /home/oneuptime/.ssh/authorized_keys with chmod 600
ssh-keygen -lf /etc/ssh/ssh_host_ed25519_key.pub
```

FreeBSD と OpenBSD では、root としてシステム標準のコマンドでユーザーを作成します。

```bash
# FreeBSD
pw useradd oneuptime -m -s /bin/sh
# OpenBSD
useradd -m -s /bin/sh oneuptime
# Both, with your public key in oneuptime.pub
install -d -o oneuptime -m 700 /home/oneuptime/.ssh
install -o oneuptime -m 600 oneuptime.pub /home/oneuptime/.ssh/authorized_keys
```

プローブは TCP ポート `22` 経由で読み取りコマンドだけを実行し、`sudo` は使いません。

- **Linux:** `uname`、`hostname`、`nproc`、`df`、`ps`、`systemctl`、`cat`、`head`。`/proc` のファイルと `/etc/os-release` を読み取ります。
- **FreeBSD:** `uname`、`sysctl`、`df`、`swapinfo`、`netstat`、`iostat`、`ifconfig`、`ps`、`date`、`id`、`cat`。
- **OpenBSD:** `uname`、`sysctl`、`vmstat`、`systat`、`df`、`mount`、`swapctl`、`netstat`、`ifconfig`、`ps`、`date`、`cat`。

@tab Windows (WinRM)
TCP ポート `5986` で HTTPS 経由の WinRM を有効にし、専用のローカルアカウントまたは Active Directory アカウントを作成します。CPU、メモリ、ディスク、ネットワーク、プロセスの読み取りに管理者権限は不要です。

```powershell
winrm quickconfig -transport:https
Add-LocalGroupMember -Group "Remote Management Users" -Member "oneuptime"
Add-LocalGroupMember -Group "Performance Monitor Users" -Member "oneuptime"
```

`wmimgmt.msc`（またはドメイン全体のグループポリシー）で、`root\cimv2` WMI 名前空間に対する **Enable Account** と **Remote Enable** をこのアカウントに付与します。ドメインコントローラーでは、この 2 つのグループはドメインのグループです。`Add-ADGroupMember` でアカウントを追加してください。**WinRM Basic** よりも **WinRM NTLM** （HTTPS `5986` 上の NTLMv2）を推奨します。

Windows サービスにはさらに権限が必要です。ネットワーク経由では、Windows はサーバーの管理者か、[サービスを一覧表示して照会する権限](https://learn.microsoft.com/windows/win32/services/service-security-and-access-rights)を与えられたアカウントにしかサービスを一覧表示しません。ドメインアカウントが最適です。`LocalAccountTokenFilterPolicy` が設定されていない限り、Windows はネットワーク経由のローカル管理者の権限を制限します。サービスを収集しない場合は、**その他の項目** の **サービス状態を収集** をオフにするか、あとからホストの **設定** ページでオフにします。

@tab SNMP
UDP ポート `161` で `snmpd` を構成し、読み取り専用の SNMPv3 `authPriv` ユーザー（認証に SHA-256 または SHA-512、プライバシーに AES-128 または AES-256）を設定します。SNMPv2c コミュニティ文字列は、隔離されたレガシーネットワークでのみ使用してください。

```conf title="snmpd.conf"
rouser oneuptime priv
```

プローブは標準の `SNMPv2-MIB`、`HOST-RESOURCES-MIB`、`UCD-SNMP-MIB`、`IF-MIB` OID を読み取ります。

@tab ベアメタル BMC (Redfish)
TCP ポート `443` で到達可能なサーバーの BMC Web インターフェース（Dell iDRAC、HPE iLO、Supermicro BMC、Lenovo XCC など）に **ReadOnly** ユーザーを作成します。

プローブは `/redfish/v1/` 配下の HTTP `GET` エンドポイントのみを呼び出し、`hw.host.power_state`、`hw.host.health`、`hw.power`、`hw.power_supply.status`、`hw.temperature`、`hw.temperature.status`、`hw.fan.speed`、`hw.fan.status`、`hw.disk.status` メトリクスを出力します。これらは OneUptime のベアメタルアラートテンプレートと連携します。
:::

## エージェントなしでホストを追加する

:::steps
### 認証情報プロファイルを作成する

**製品 → インフラストラクチャ → ホスト → 構成 → 認証情報プロファイル** を開き、使用するプロトコルと認証方式のプロファイルを作成します。プロファイルを一度保存すれば、必要な数のホストで再利用できます。

### ホストを追加を開く

**製品 → インフラストラクチャ → ホスト** を開き、**ホストを追加** をクリックして **エージェントなしで監視** を選択します。

### プロトコル、プローブ、プロファイルを選ぶ

**Linux / BSD (SSH)**、**Windows (WinRM / WMI)**、**SNMP**、または **ベアメタル BMC (Redfish)** を選択します。ホストの IP アドレスまたはホスト名を入力し、カスタムプローブと認証情報プロファイルを選びます。ポート、TLS 設定、収集間隔（1〜60 分）と、何を収集するかを変更するには **その他の項目** を開きます。**サービス状態を収集** はオン、**上位プロセスを収集** はオンにするまでオフです。

### 接続をテストしてフィンガープリントを信頼する

**接続をテスト** をクリックします。プローブがホストに接続して認証を検証し、検出された OS、CPU コア数、メモリ、ファイルシステムを報告します。読み取れなかったものとその理由も表示します。たとえば systemd のないホストのサービスや、権限のない Windows のサービスです。

SSH ホストおよび自己署名証明書を使う WinRM HTTPS や Redfish の場合、最初のテストは認証情報を送信する前で停止（または証明書検証で失敗）し、ホストの SHA-256 フィンガープリントを表示します。対象ホストでフィンガープリントを照合し、**このフィンガープリントを信頼して再テスト** をクリックします。

### 保存して監視を開始する

**保存して監視を開始** をクリックします。ホストのページが開き、初回のポーリングが成功すると **エージェントなしデータ収集 (プローブ)** ステータスカードに **収集中** と表示されます。
:::

## 複数のホストをまとめて追加する

### 一括インポート（CSV またはリスト）

**ホストを追加 → エージェントなしで監視** を開き、**一括インポート (CSV / リスト)** に切り替えると、共通のプロトコル、プローブ、認証情報プロファイルを使って一度のバッチで最大 250 台のホストを登録できます。各行にホストを記述するか、省略可能な列を含む CSV を貼り付けます。

```csv title="hosts.csv"
address,name,port,trusted_fingerprint
10.0.1.10,web-prod-01,22,
10.0.1.11,web-prod-02,22,SHA256:47DEQpj8HBSa+/TImW+5JCeuQeRkm5NMpJWZG3hSuFU
10.0.1.12,db-prod-01,2222,
```

### Infrastructure as Code（Terraform）

`HostCredentialProfile` と `Host` はどちらも OneUptime API および Terraform プロバイダーから利用でき、すべてのシークレット属性は書き込み専用かつセンシティブとして扱われます。

```hcl title="agentless-hosts.tf"
resource "oneuptime_host_credential_profile" "linux_ssh" {
  name            = "Linux Prod SSH"
  protocol        = "SSH"
  auth_method     = "SshKey"
  username        = "oneuptime"
  ssh_private_key = var.oneuptime_ssh_private_key
}

resource "oneuptime_host" "web_prod_01" {
  name                           = "web-prod-01"
  host_identifier                = "web-prod-01"
  collection_method              = "Probe"
  collection_protocol            = "SSH"
  collection_address             = "10.0.1.10"
  collection_port                = 22
  collection_probe_id            = var.custom_probe_id
  host_credential_profile_id     = oneuptime_host_credential_profile.linux_ssh.id
  collection_interval_in_minutes = 1

  # Top processes are off by default. maxProcesses is how many to read, 25 if left out.
  collection_options = jsonencode({ collectProcesses = true, maxProcesses = 50 })
}
```

## セキュリティとフィンガープリントのピン留め

- **暗号化された書き込み専用の認証情報。** パスワード、SSH 秘密鍵、SSH パスフレーズ、SNMP コミュニティ文字列、SNMPv3 キーは保存時に暗号化され、API やダッシュボードから返されることはありません。割り当てられたプローブへ HTTPS で配信されるときのみメモリ上で復号されます。
- **厳格な ID ピン留め。** SSH ホスト鍵および TLS 証明書（WinRM HTTPS と Redfish）が検証なしに受け入れられることはありません。SHA-256 フィンガープリントを一度ピン留めしておけば、後からホストの鍵や証明書が変更された場合に `HostKeyChanged` または `CertificateChanged` で収集が直ちに一時停止され、新しいフィンガープリントを確認して **新しいフィンガープリントを信頼して再試行** をクリックするまで再開しません。
- **自動ロックアウト保護。** `AuthenticationFailed` が発生すると、OneUptime は誤った認証情報での再試行を続けずにスケジュールされたポーリングを直ちに一時停止し、Active Directory アカウントのロックアウトや `fail2ban` による遮断を防ぎます。認証情報プロファイルを修正してから **再試行** をクリックします。

## プローブとコレクターを切り替える

任意のホストの **設定** ページを開きます。

- エージェントなしホストでは、**コレクターに切り替え** をクリックし、そのホストの **コレクター** ページにあるコマンドをマシンで実行します。コマンドはログ、Windows イベントログ、継続的プロファイリング用の [OpenTelemetry Collector](/docs/telemetry/hosts) をインストールし、マシンがどのホストかを伝えます (`--host-name`)。マシン自身の名前が何であっても、ホストの履歴、モニター、ラベル、所有者はそのまま維持されます。
- コレクターホストでは、**エージェントなし (プローブ) に切り替え** をクリックしてプロトコル、プローブ、認証情報プロファイルを選択し、初回のプローブポーリングが成功したらコレクターを停止します。

## リファレンス

| 設定 | デフォルト | 上限または備考 |
| --- | --- | --- |
| 収集間隔 | 1 分 | 1〜60 の整数（分）。5 分より長い間隔で読み取られるホストは、15 分後ではなく、読み取りが 2 回続けて欠けたときに **報告なし** になり、そのモニター [Host Stopped Reporting](/docs/monitor/host-monitor) も同じだけ待ちます。 |
| プローブあたりの同時収集数 | 16 | 遅い収集が積み上がることはありません |
| 収集あたりの最大レポートサイズ | 16 MiB | より大規模なホストには OpenTelemetry Collector を使用してください |
| 接続テストのタイムアウト | 開始まで 90 秒、実行 120 秒 | プロジェクトあたり同時に最大 10 件のテスト |
| 収集する上位プロセス数 | **上位プロセスを収集** をオンにするまではなし、その後は 25 | 1 から 100。API または Terraform で、ホストの `collectionOptions` の `maxProcesses` に設定 |
| CSV 一括インポート | 1 バッチ | インポートあたり最大 250 台のホスト |

## トラブルシューティング

:::details ホスト鍵または TLS 証明書が信頼されていない、または変更された
ホストが未ピン留めの SSH 鍵（`HostKeyUntrusted`）または自己署名 TLS 証明書（`CertificateUntrusted`）を提示した場合は、対象マシン上で SHA-256 フィンガープリントを確認し、OneUptime で信頼してください。鍵や証明書がローテーションされた場合（`HostKeyChanged` または `CertificateChanged`）は、意図したローテーションであることを確認したうえで、ホストの **設定** ページから **新しいフィンガープリントを信頼して再試行** をクリックします。
:::

:::details 認証に失敗して収集が一時停止した
OneUptime は Active Directory のロックアウトや `fail2ban` による遮断を防ぐため、`AuthenticationFailed` が発生するとポーリングを自動的に一時停止します。**ホスト → 構成 → 認証情報プロファイル** でユーザー名、ドメイン、鍵、または SNMPv3 キーを確認してから、ホストの **設定** ページで **再試行** をクリックしてください。
:::

:::details メトリクスまたはサービスの読み取りで権限が拒否された
Linux ユーザーが `/proc` を読み取り `systemctl list-units` を実行できること、Windows アカウントが `Remote Management Users` と `Performance Monitor Users` に所属し `root\cimv2` の読み取り専用アクセス権を持つこと、または Redfish ユーザーに **ReadOnly** ロールが付与されていることを確認してください。Windows サービスのように一部だけが拒否された場合、残りは収集され、ホストの **設定** ページに何がなぜ除外されたかが表示されます。
:::

:::details ホストに到達できない、または接続がタイムアウトした
カスタムプローブから対象ホストの TCP `22`（SSH）、TCP `5986`（WinRM HTTPS）、UDP `161`（SNMP）、または TCP `443`（Redfish）に到達できること、およびホストのファイアウォールがプローブの IP アドレスからのトラフィックを許可していることを確認してください。
:::

:::details プローブが接続テストを受け取らない
選択したカスタムプローブが接続済みであり、エージェントなしホスト収集に対応した OneUptime リリースに更新されていることを確認してください。どのプローブもテストを受け取らない場合、テストは 90 秒で期限切れになります。
:::

:::details コレクターに切り替えた後、ホストが一覧に 2 つ表示される
マシンがどのホストかを伝えないコマンド (**ホストを追加** のコマンドなど) でコレクターがインストールされ、マシン自身の名前が OneUptime でのホスト名と異なっています。たとえば `web-prod-01.example.com` ではなく `web-prod-01` です。最初のホストの **コレクター** ページにあるコマンドをマシンで実行し、その後 2 つ目のホストを削除してください。手動でセットアップしたコレクターの場合は、代わりにその環境で `OTEL_RESOURCE_ATTRIBUTES=oneuptime.host.identifier=NAME` を設定します。`NAME` は、最初のホストの **設定** ページにある **ホスト名 (host.name)** です。
:::

## 次のステップ

:::cards
- [ホスト](/docs/telemetry/hosts): 単一のコマンドでマネージド OpenTelemetry Collector をインストールします。
- [ホスト OpenTelemetry Collector](/docs/telemetry/host-otel-collector): ログやカスタムスクレイパー向けに `otelcol-contrib` を手動で構成します。
- [ホスト モニター](/docs/monitor/host-monitor): CPU、メモリ、ディスク、サービス、ベアメタル BMC ハードウェアに対してアラートを出します。
- [カスタム プローブ](/docs/probe/custom-probe): プライベートネットワーク内にカスタムプローブをデプロイします。
:::
