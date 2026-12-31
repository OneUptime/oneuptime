# Air-Gapped-Installation

Installieren Sie OneUptime auf einem Kubernetes-Cluster ohne Route ins Internet oder mit [Docker Compose](#docker-compose) auf einem eigenen Server. Sie bringen die Images eines Releases und sein signiertes Helm-Chart hinüber, richten das Chart auf Ihre eigene Registry aus und lizenzieren die Enterprise Edition offline. Die Images und das Chart sind dieselben wie bei jeder anderen Installation: Es gibt keine eigene Air-Gapped-Edition.

:::cards
- [Das Release hinüberbringen](#das-release-hinüberbringen): Ein Skript speichert jedes Image und das Chart und lädt sie in Ihre Registry.
- [Aus Ihrer Registry installieren](#aus-ihrer-registry-installieren): Die Werte, die das Chart nach innen ausrichten.
- [Die Enterprise Edition offline lizenzieren](#die-enterprise-edition-offline-lizenzieren): Ein signiertes Token, geprüft innerhalb der Installation.
- [Was noch nach außen verbindet](#was-noch-nach-außen-verbindet): Jede verbleibende Verbindung und was Sie stattdessen verwenden.
- [Docker Compose](#docker-compose): Einen einzelnen Server aus einem Bundle oder aus Ihrer eigenen Registry installieren und aktualisieren.
:::

## Bevor Sie beginnen

- **Ein Rechner mit Internetzugang**, mit [Helm 3](https://helm.sh/docs/intro/install/) und einem der Werkzeuge `crane`, `skopeo` oder `docker`, um Images zu kopieren.
- **Eine Registry im abgeschotteten Netzwerk**, aus der Ihr Cluster seine Images zieht, und ein Pull-Secret von Kubernetes dafür, falls sie Anmeldedaten verlangt.
- **Ein Rechner im abgeschotteten Netzwerk**, der diese Registry erreicht, mit demselben Image-Werkzeug sowie `helm` und `kubectl` für den Cluster.

## Das Release hinüberbringen

:::steps
### Das Skript herunterladen

Laden Sie auf dem Rechner mit Internetzugang das Skript herunter, das jedes OneUptime ausliefert, auch OneUptime Cloud:

```bash
curl -fsSL https://oneuptime.com/install/air-gapped -o air-gap.sh
```

### Sehen, was das Release ausführt

```bash
bash air-gap.sh images --version 14.0.102
```

Es lädt das Chart des Releases herunter und gibt jedes Image aus, das es ausführt: die eigenen von OneUptime sowie die Images von PostgreSQL, ClickHouse und Valkey, die das Chart bereitstellt. Fügen Sie `--values values.yaml` hinzu, damit auch die Images von allem aufgeführt werden, was Ihre Werte einschalten, etwa PgBouncer, vLLM oder die Datenbank-Operatoren, und `--edition enterprise` für die Enterprise Edition.

### Die Signaturen prüfen

Prüfen Sie, solange Sigstore noch erreichbar ist, dass jedes Image und das Chart diejenigen sind, die OneUptime veröffentlicht hat: siehe [Lieferkettensicherheit](/docs/self-hosted/supply-chain-security).

### Das Bundle speichern

```bash
bash air-gap.sh save --version 14.0.102 --values values.yaml
```

Es schreibt den Ordner `oneuptime-air-gap-14.0.102`: jedes Image als Datei, das Chart mit seiner Signatur, `diagnose.sh`, das die Installation prüft, sobald sie läuft, und `SHA256SUMS`, eine Prüfsumme für jede Datei. Es speichert `linux/amd64`-Images; fügen Sie `--platform linux/arm64` für einen Arm-Cluster hinzu.

### Den Ordner hinüberbringen

Kopieren Sie den ganzen Ordner ins abgeschottete Netzwerk, auf dem Weg, den Ihr Netzwerk erlaubt. Nichts darin braucht auf der anderen Seite das Internet.

### In Ihre Registry pushen

Auf dem Rechner im abgeschotteten Netzwerk:

```bash
bash air-gap.sh push --bundle oneuptime-air-gap-14.0.102 --registry registry.example.com
```

Es prüft zuerst jede Datei gegen `SHA256SUMS` und hält an, ohne etwas zu pushen, wenn eine abweicht. Dann pusht es jedes Image mit demselben Namen und Tag in Ihre Registry und gibt die Werte aus, die das Chart darauf ausrichten. Fügen Sie `--insecure` hinzu, wenn `crane` oder `skopeo` eine Registry mit einem Zertifikat erreichen sollen, dem sie nicht vertrauen.
:::

## Aus Ihrer Registry installieren

Diese Werte verlegen mit einer einzigen Einstellung, `global.imageRegistry`, jedes Image in Ihre Registry und schalten jede Verbindung ab, die OneUptime von sich aus aufbaut:

```yaml title="values.yaml"
global:
  imageRegistry: registry.example.com
image:
  tag: "14.0.102"
imagePullSecrets:
  - name: internal-registry
updateCheck:
  disabled: true
instanceCheckIn:
  disabled: true
dnsConfig:
  nameservers: []
probes:
  one:
    allowPrivateNetworkMonitors: true
    internetAccessCheckEnabled: false
webhooks:
  allowPrivateNetwork: true
```

| Einstellung | Was sie bewirkt |
| --- | --- |
| `global.imageRegistry` | Bezieht die Images von OneUptime (darunter das des Runners, das auch die kubectl-Jobs des Charts ausführen) sowie die Images von PostgreSQL, ClickHouse, Valkey, PgBouncer und vLLM aus Ihrer Registry, unter den Namen, die `air-gap.sh push` verwendet hat. |
| `image.tag` | Legt das Release fest, das Sie hinübergebracht haben. |
| `imagePullSecrets` | Gibt jedem Pod, den das Chart ausführt, das Pull-Secret für Ihre Registry. |
| `updateCheck.disabled` | Stoppt die tägliche Prüfung auf neue Releases und Sicherheitshinweise über die API von GitHub. Siehe [Update- und Sicherheitsprüfungen](/docs/self-hosted/update-checks). |
| `instanceCheckIn.disabled` | Stoppt die tägliche Meldung an `oneuptime.com` und das Angebot des Registrierungsformulars, von dort E-Mails zu neuen Releases zu erhalten. |
| `dnsConfig.nameservers` | Lässt die öffentlichen Resolver weg, auf die Sonden zurückgreifen, sodass jede Abfrage bei Ihrem eigenen DNS bleibt. |
| `probes.one.internetAccessCheckEnabled` | Die Sonde fragt bekannte Websites wie `google.com` nicht mehr, ob sie das Internet noch erreicht: Sie meldet jede fehlgeschlagene Prüfung so, wie sie ist. Setzen Sie auf einer [benutzerdefinierten Sonde](/docs/probe/custom-probe) im abgeschotteten Netzwerk `PROBE_INTERNET_ACCESS_CHECK_ENABLED=false`. |
| `probes.one.allowPrivateNetworkMonitors`, `webhooks.allowPrivateNetwork` | Lässt Monitore und Webhooks private Adressen erreichen, und jede Adresse im abgeschotteten Netzwerk ist eine solche. Siehe [Zugriff auf private Netzwerke](/docs/self-hosted/private-network-access). |

Für die Enterprise Edition fügen Sie `type: enterprise-edition` unter `image` hinzu. Installieren Sie dann aus dem Chart im Bundle:

```bash
helm install oneuptime oneuptime-air-gap-14.0.102/chart/oneuptime-14.0.102.tgz \
  --namespace oneuptime --create-namespace -f values.yaml
```

> [!NOTE]
> `global.imageRegistry` lässt ein Image, dessen Name bereits eine Registry enthält, unverändert, etwa `ghcr.io/cloudnative-pg/postgresql` von CloudNativePG. `air-gap.sh push` listet diese Images auf: Setzen Sie den Wert, der jedes davon benennt, etwa `postgresOperator.cnpg.imageName`, auf seine Kopie in Ihrer Registry. Die Operatoren, die das Chart installieren kann (KEDA, CloudNativePG und der ClickHouse-Operator von Altinity), beziehen ihre Registry aus ihren eigenen Werten.

## Die Enterprise Edition offline lizenzieren

Eine Installation der Enterprise Edition ohne Route nach außen wird mit einem signierten Lizenz-Token statt mit einem Lizenzschlüssel aktiviert. Ein Master-Admin liest die **Instanz-ID** unter **Admin Dashboard > Einstellungen > Lizenz** ab, und OneUptime stellt für diese Instanz ein Token aus. Die Installation prüft das Token gegen die in das Release eingebauten Signaturschlüssel und kontaktiert OneUptime nie. Siehe [Offline-Aktivierung](/docs/self-hosted/enterprise#offline-aktivierung-installationen-ohne-internetzugang).

## Aktualisieren

Aktualisierungen nehmen denselben Weg. Speichern Sie das Bundle des nächsten Releases mit `air-gap.sh save --version`, bringen Sie es hinüber, pushen Sie es, ändern Sie `image.tag` und lesen Sie die Hinweise zu diesem Release unter [Aktualisierung](/docs/installation/upgrading), bevor Sie `helm upgrade` mit dem neuen Chart ausführen. Das Chart führt die Datenbankmigrationen in einem eigenen Job aus, innerhalb Ihres Clusters.

## Docker Compose

Ein Server, der OneUptime mit [Docker Compose](/docs/installation/docker-compose) betreibt, bekommt jedes Release in einem eigenen Bundle: jedes Image, das seine Compose-Dateien ausführen, darunter die der Datenbanken und der Backups, und die Dateien des Releases, die `npm start` und `npm run update` ausführen. Dasselbe Skript speichert das Bundle auf dem Rechner mit Internetzugang und lädt es auf dem Server. Auf dem Rechner mit Internetzugang braucht es git und ein Image-Werkzeug, kein Helm; der Server braucht, was jede Docker-Compose-Installation braucht: Docker mit Docker Compose, git und Node.js.

:::steps
### Das Release speichern

Auf dem Rechner mit Internetzugang:

```bash
bash air-gap.sh save --compose --version 14.0.102
```

Es schreibt den Ordner `oneuptime-air-gap-14.0.102`: jedes Image als Datei, die Dateien des Releases als git-Repository, das genau dieses eine Release enthält, und `SHA256SUMS`. Fügen Sie `--edition enterprise` für die Enterprise Edition hinzu und `--platform linux/arm64` für einen Arm-Server. `--source` nimmt die Dateien des Releases aus Ihrer eigenen Kopie des OneUptime-Repositorys statt von GitHub.

### Das Bundle hinüberbringen

Kopieren Sie den ganzen Ordner auf den Server, auf dem Weg, den Ihr Netzwerk erlaubt.

### Das Release installieren

Auf dem Server:

```bash
bash air-gap.sh load --bundle oneuptime-air-gap-14.0.102 --install oneuptime
```

Es prüft zuerst jede Datei gegen `SHA256SUMS` und hält an, ohne etwas zu ändern, wenn eine abweicht. Dann lädt es jedes Image unter dem Namen in Docker, unter dem die Compose-Dateien es ausführen, checkt die Dateien des Releases in den neuen Ordner `oneuptime` aus und schreibt dessen `config.env`, mit `APP_TAG` auf das Release gesetzt. Setzen Sie dort `HOST` und die Einstellungen unten, und starten Sie dann OneUptime: `cd oneuptime && npm start`.
:::

Diese Einstellungen in `config.env` schalten jede Verbindung ab, die OneUptime von sich aus aufbaut, wie es die Werte des Charts oben tun:

```bash title="config.env"
DISABLE_UPDATE_CHECK=true
DISABLE_INSTANCE_CHECK_IN=true
GLOBAL_PROBE_1_INTERNET_ACCESS_CHECK_ENABLED=false
PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=true
ALLOW_PRIVATE_NETWORK_WEBHOOKS=true
```

Die verbleibenden Verbindungen stehen unter [Was noch nach außen verbindet](#was-noch-nach-außen-verbindet). Ihre Einstellungen stehen ebenfalls in `config.env`: `DISABLE_MCP_OAUTH_CLIENT_ID_METADATA_DOCUMENTS=true` für die Anmeldung über MCP, `GLOBAL_PROBE_1_CERTIFICATE_REVOCATION_CHECK_ENABLED=false` für Prüfungen auf widerrufene Zertifikate und `CLAMAV_PRIVATE_MIRROR`, `CLAMAV_DISABLE_FRESHCLAM=true` oder `CLAMAV_HOST` für ClamAV.

### Aus einem Bundle aktualisieren

Speichern Sie das nächste Release auf dieselbe Weise, bringen Sie seinen Ordner hinüber und führen Sie im Ordner der Installation aus:

```bash
ONEUPTIME_UPDATE_BUNDLE=/path/to/oneuptime-air-gap-14.0.103 npm run update
```

Bevor es etwas ändert, prüft `npm run update` jede Datei des Bundles gegen `SHA256SUMS` und ob das Bundle die Edition enthält, die diese Installation ausführt, für den Prozessor dieses Servers. Dann nimmt es die Dateien des Releases aus dem Bundle statt von GitHub, mit den Prüfungen, die jedes Update macht: dem Halt vor einer übersprungenen Hauptversion, dem Backup und dem Platz auf der Festplatte. Es lädt die Images in Docker, bevor die Dateien wechseln, überspringt `docker compose pull`, setzt `APP_TAG` auf das Release und startet es. Lesen Sie zuerst die Hinweise zum Release unter [Aktualisierung](/docs/installation/upgrading), und aktualisieren Sie immer nur um eine Hauptversion, mit einem Bundle für jede. `npm run rollback` geht auf dieselbe Weise zurück, aus dem Bundle des Releases, zu dem es zurückkehrt: `ONEUPTIME_UPDATE_BUNDLE=/path/to/oneuptime-air-gap-14.0.102 npm run rollback`.

Wenn `npm run update` GitHub nicht erreicht und kein Bundle hat, sagt es das und wie Sie aus einem Bundle aktualisieren, und ändert nichts.

### Ihre eigene Registry verwenden

Um stattdessen aus einer Registry im abgeschotteten Netzwerk zu ziehen, pushen Sie das Bundle hinein, wie beim Chart:

```bash
bash air-gap.sh push --bundle oneuptime-air-gap-14.0.102 --registry registry.example.com
```

Setzen Sie dann `IMAGE_REGISTRY` in `config.env` auf die Registry, so wie `push` sie ausgibt:

```bash title="config.env"
IMAGE_REGISTRY=registry.example.com
```

Docker Compose zieht dann jedes Image von dort, auch die der Datenbanken, unter den Namen, die Docker Hub ihnen gibt, etwa `registry.example.com/oneuptime/app:14.0.102` und `registry.example.com/postgres:15`. `backup.sh`, `restore.sh` und die Kopie der Backups außerhalb des Servers beziehen ihre ebenfalls von dort. Eine Registry mit einem Pfad, etwa `registry.example.com:5000/oneuptime`, funktioniert genauso. Ist die Einstellung leer, kommen die Images von Docker Hub.

Die Dateien des Releases kommen weiterhin in seinem Bundle hinüber: `ONEUPTIME_UPDATE_BUNDLE=<folder> npm run update` nimmt sie daraus und lädt seine Images ebenfalls unter den Namen Ihrer Registry, sodass nichts gezogen wird. Mit einem Spiegel des OneUptime-Repositorys im abgeschotteten Netzwerk als `origin` der Installation nimmt `npm run update` die Dateien aus dem Spiegel und zieht die Images aus Ihrer Registry, sobald Sie das Release dorthin gepusht haben.

## Was noch nach außen verbindet

Mit den Werten oben baut OneUptime von sich aus keine Verbindung aus Ihrem Netzwerk heraus auf. Was bleibt, verbindet sich nur nach außen, wenn jemand es einrichtet oder nutzt:

| Verbindung | Wann | Im abgeschotteten Netzwerk |
| --- | --- | --- |
| Push der mobilen App | Jemand meldet sich in der mobilen App von OneUptime an diesem Server an: Push läuft über das Push-Relay von OneUptime unter `oneuptime.com` oder über Expo mit Ihrem eigenen Token. | Alarmieren Sie Personen stattdessen per E-Mail, Webhook oder über einen Chat-Server in Ihrem Netzwerk. Siehe [Push-Benachrichtigungen](/docs/self-hosted/push-notifications). Auf einem Android-Telefon kann die App ihre Alarme über einen Push-Server bekommen, den Sie selbst betreiben: siehe [Telefone ohne Google alarmieren](/docs/self-hosted/push-notifications#push-ohne-internetzugang-mit-unifiedpush). Für die mobile Alarmierung ohne Internetzugang und ohne APNs/FCM können Sie mit den [benutzerdefinierten Benachrichtigungskanälen](/docs/self-hosted/custom-notification-channels#mqtt-broker-als-transport) der Enterprise Edition auch direkt an einen internen MQTT-Broker senden. Um auf Android-Geräten zu alarmieren, die ein MDM verwaltet, kombinieren Sie das mit der [Vorlage Android MQTT On-Call Companion](https://github.com/OneUptime/oneuptime/tree/{{RELEASE_GIT_REF}}/Examples/android-mqtt-oncall-companion): Sie ist reines Kotlin, lässt sich prüfen und kommt ohne Google Mobile Services aus. |
| DNSSEC-Prüfungen von DNS-Monitoren | Ein DNS-Monitor ohne eigenen DNS-Server prüft DNSSEC gegen `8.8.8.8`. | Geben Sie jedem DNS-Monitor Ihren eigenen DNS-Server. |
| Domain-Monitore | Sie lesen Registrierungsdaten von den RDAP-Servern der Registrierungsstellen, die über IANA gefunden werden. | Verzichten Sie auf Domain-Monitore. |
| Prüfungen auf widerrufene Zertifikate | Bei einem Monitor für eine `https`-Adresse fragt die Sonde die ausstellende Stelle des Zertifikats, ob sie es widerrufen hat, unter der Adresse, die das Zertifikat nennt. | Lassen Sie sie für Zertifikate Ihrer eigenen Zertifizierungsstelle an, die im abgeschotteten Netzwerk antwortet. Für Zertifikate einer öffentlichen Stelle setzen Sie `probes.one.certificateRevocationCheckEnabled: false`: Sonst wartet die Sonde einige Sekunden auf jede Stelle, die sie nicht erreicht. |
| Anmeldung über MCP | Ein MCP-Client, der seine Metadaten über eine Adresse angibt, wird von dieser Adresse gelesen. | Setzen Sie `mcpOAuth.disableClientIdMetadataDocuments: true`. |
| Zertifikate | Die Installation bestellt bei Let's Encrypt ein Zertifikat für ihre eigene Adresse, wenn Sie `ssl.provision` einschalten, und für die eigene Domain einer Statusseite, für die keines hochgeladen ist. | Versehen Sie die eigene Adresse mit Ihrem eigenen Zertifikat aus `ssl.certificate.existingSecret` (siehe [Ein eigenes Zertifikat verwenden](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/configuration.md#use-your-own-certificate)), und laden Sie für die Domain jeder Statusseite ein Zertifikat hoch. Um internen PKI-CAs in OneUptime, bei ClickHouse-S3/Ceph/MinIO-Backups und Cold-Tiering sowie im SIP Voice Gateway ohne Deaktivierung der TLS-Prüfung zu vertrauen, setzen Sie `ssl.trustedCaBundle` in Helm oder `TRUSTED_CA_CERTIFICATES_FILE` in Docker Compose. |
| Malware-Prüfung | Mit `clamav.enabled` lädt das ClamAV des Charts beim Start seine Signaturen von `database.clamav.net` herunter und hält sie aktuell. | Richten Sie `clamav.privateMirror` auf einen internen CVD-Signaturspiegel (mit `ssl.trustedCaBundle` für HTTPS-Spiegel mit interner CA), setzen Sie `clamav.disableFreshclam: true` mit vorab geladenen Signaturen in `clamav.existingSignaturesPvc`, oder betreiben Sie einen eigenen ClamAV-Daemon und setzen Sie `clamav.host` auf seine Adresse. Mit Docker Compose setzen Sie `CLAMAV_PRIVATE_MIRROR` oder `CLAMAV_DISABLE_FRESHCLAM=true`. |
| Integrationen | E-Mail, SMS und Anrufe, Slack und Microsoft Teams, gehostete KI-Modelle: jeweils erst, wenn Sie sie einrichten. | Verwenden Sie Ihren eigenen Mailserver, ein [SMS- und Anruf-Gateway](/docs/self-hosted/sms-and-call-gateway) und ein [Modell, das Sie selbst betreiben](/docs/ai/llm-provider). |

[Verbindungen aus Ihrem Netzwerk heraus](/docs/self-hosted/architecture#verbindungen-aus-ihrem-netzwerk-heraus) listet jede Verbindung auf, die eine selbst gehostete Installation aufbaut, mit der Seite zu jeder.

## Fehlerbehebung

:::details push hält mit „does not match SHA256SUMS“ an
Eine Datei hat sich auf dem Weg hinüber verändert. Kopieren Sie den Ordner erneut; `push` pusht nichts, bis jede Datei übereinstimmt. `load` und `npm run update` halten auf dieselbe Weise an, bevor sie ein Image laden oder eine Datei ändern.
:::

:::details Pods bleiben in ImagePullBackOff
Prüfen Sie, dass `imagePullSecrets` ein Secret nennt, das im Namespace des Releases existiert, und dass `kubectl describe pod` ein Image unter Ihrer Registry zeigt. Ein Image, das noch eine andere Registry nennt, ist eines, das `global.imageRegistry` so lässt, wie es geschrieben ist: siehe den Hinweis unter [Aus Ihrer Registry installieren](#aus-ihrer-registry-installieren).
:::

:::details Etwas anderes funktioniert nicht
Führen Sie das `diagnose.sh` des Bundles auf einem Rechner aus, dessen `kubectl` den Cluster erreicht: `bash oneuptime-air-gap-14.0.102/diagnose.sh --namespace oneuptime`. Es prüft die Pods, die Datenbanken und die Adresse, die Personen öffnen, und sagt, was zu beheben ist. Siehe [Ihre Installation prüfen](/docs/installation/kubernetes#ihre-installation-prüfen).
:::

## Nächste Schritte

:::cards
- [Lieferkettensicherheit](/docs/self-hosted/supply-chain-security): Jedes Image und das Chart prüfen, bevor sie hinübergehen.
- [Härtungsleitfaden](/docs/self-hosted/hardening): Die Installation für ein reguliertes Netzwerk absichern.
- [NIST SP 800-53-Zuordnung](/docs/self-hosted/nist-800-53): Was OneUptime abdeckt und was bei Ihnen bleibt.
- [Enterprise Edition](/docs/self-hosted/enterprise): Editionen, Lizenzierung und Offline-Aktivierung.
:::
