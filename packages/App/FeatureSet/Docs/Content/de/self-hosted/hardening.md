# Härtungsleitfaden

Sichern Sie ein selbst gehostetes OneUptime für ein reguliertes oder abgeschottetes Netzwerk ab: Führen Sie seine Container mit den geringsten Rechten aus, die sie brauchen, halten Sie seinen Datenverkehr innerhalb Ihrer Systemgrenze und schalten Sie die Kontrollen ein, die Sicherheitsprüfungen verlangen. Jeder Abschnitt nennt die Einstellung, die dafür sorgt.

Für OneUptime gibt es keinen DISA STIG. Dieser Leitfaden folgt dem, was STIG- und SRG-Prüfungen üblicherweise von einer Anwendung auf Kubernetes verlangen, und sagt, wo nicht OneUptime, sondern Ihre Plattform eine Anforderung erfüllt. Was Ihre Autorisierung braucht, entscheidet Ihr Prüfer.

:::cards
- [Geringste Rechte](#die-container-mit-geringsten-rechten-ausführen): Was jeder Container darf, und welche mehr dürfen und warum.
- [Netzwerk](#den-datenverkehr-innerhalb-ihrer-systemgrenze-halten): Keine Verbindung nach außen von sich aus, und Netzwerkrichtlinien.
- [Identität](#steuern-wer-sich-anmeldet): Single Sign-On für alle, zwei Faktoren, Sitzungslimits.
- [FIPS 140](#kryptografie-und-fips-140): Was die Images von OneUptime verwenden und wohin ein validiertes Modul gehört.
:::

## Die Container mit geringsten Rechten ausführen

Das Helm-Chart gibt jedem Container, was er braucht, und nicht mehr, ohne dass Sie etwas einstellen. Die Dienste von OneUptime laufen als UID 1000, das Ingress-Gateway als nginx' eigener Benutzer und die Sonde als UID 65532. Keiner davon läuft als root, erhält im Betrieb weitere Rechte oder hat ein Token für die Kubernetes-API. Sie laufen unter dem seccomp-Profil `RuntimeDefault`, auf einem Root-Dateisystem, in das sie nicht schreiben können. Ein Namespace, der Pod Security `baseline` durchsetzt, nimmt jeden Pod des Charts an.

Einige Container behalten absichtlich mehr:

| Container | Was er behält | Warum |
| --- | --- | --- |
| PostgreSQL und ClickHouse | Sie starten als root und wechseln dann zu ihrem eigenen Benutzer. | Um diesem Benutzer die Daten zu geben, die eine Installation schon hat. |
| Globaler Runner | Das Recht, den Benutzer zu wechseln | Um jeden Schritt als eigenen Benutzer auszuführen. |

Um auch das wegzunehmen, wie es ein Namespace verlangt, der Pod Security `restricted` durchsetzt, setzen Sie einen Wert. Jeder Schritt läuft dann als der Benutzer des Runners:

```yaml title="values.yaml"
platform:
  preset: restricted
```

Auf OpenShift setzen Sie `openshift`, auf GKE Autopilot `gke-autopilot`. [Was jeder Container darf](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/configuration.md#what-each-container-may-do) listet jeden Container und seinen Benutzer auf. Was Sie im `podSecurityContext` oder `containerSecurityContext` eines Dienstes setzen, hat Vorrang vor den Werten des Charts.

Das Chart setzt absichtlich keine CPU-Limits. Ein Container, der sein Limit erreicht, wird für den Rest jeder Zehntelsekunde angehalten, auch auf einem Knoten ohne Last, und jede Anfrage, die er gerade beantwortet, wartet. Setzen Sie `<service>.resources.limits.cpu`, wenn eine Ihrer Richtlinien Limits verlangt.

## Den Datenverkehr innerhalb Ihrer Systemgrenze halten

- **Keine Verbindung nach außen von sich aus.** Mit den Werten in [Air-Gapped-Installation](/docs/installation/air-gapped#aus-ihrer-registry-installieren) baut OneUptime keine Verbindung aus Ihrem Netzwerk heraus auf, bis jemand eine Integration einrichtet. [Verbindungen aus Ihrem Netzwerk heraus](/docs/self-hosted/architecture#verbindungen-aus-ihrem-netzwerk-heraus) listet jede einzelne auf.
- **Netzwerkrichtlinien.** Das Chart legt keine `NetworkPolicy` an. Schreiben Sie Ihre eigenen: Lassen Sie eingehenden Datenverkehr nur zum Ingress-Gateway zu, erlauben Sie den Diensten, einander, die Datenbanken und Ihr DNS zu erreichen, und verweigern Sie jeden anderen ausgehenden Datenverkehr. Erlauben Sie dann ausgehenden Datenverkehr für jede Integration, die Sie einrichten, etwa für Ihren Mailserver.
- **Private Adressen.** Entscheiden Sie, was Monitore, Webhooks und Workflows innerhalb Ihres Netzwerks erreichen dürfen. Siehe [Zugriff auf private Netzwerke](/docs/self-hosted/private-network-access).
- Malware-Prüfung ohne Internetzugang: Wenn Sie das mitgelieferte ClamAV verwenden (`clamav.enabled: true` oder `COMPOSE_PROFILES=clamav`), setzen Sie `clamav.privateMirror` (`CLAMAV_PRIVATE_MIRROR`) auf einen internen CVD-Signaturspiegel (mit `ssl.trustedCaBundle` oder `TRUSTED_CA_CERTIFICATES_FILE` für HTTPS-Spiegel mit interner CA), oder setzen Sie `clamav.disableFreshclam: true` (`CLAMAV_DISABLE_FRESHCLAM=true`) mit vorab geladenen Signaturen in `clamav.existingSignaturesPvc`, damit sich ClamAV nie mit `database.clamav.net` verbindet.

## Datenverkehr bei der Übertragung verschlüsseln

- Terminieren Sie TLS für die Adresse der Installation an Ihrem Load Balancer oder Ingress, mit einem Zertifikat Ihrer eigenen Zertifizierungsstelle. Die Installation bestellt eines bei Let's Encrypt nur, wenn Sie `ssl.provision` einschalten.
- Lassen Sie `ssl.skipVerification` ausgeschaltet. Es schaltet die Zertifikatsprüfung für jeden Aufruf ab, den die Installation macht; vertrauen Sie stattdessen Ihrer internen Zertifizierungsstelle, mit `ssl.trustedCaBundle`. Siehe [Ihrer eigenen Zertifizierungsstelle vertrauen](/docs/self-hosted/private-network-access#ihrer-eigenen-zertifizierungsstelle-vertrauen).
- Laden Sie für jede Statusseite mit eigener Domain ein Zertifikat hoch: Ohne eines bestellt die Installation es bei Let's Encrypt. Siehe [Zertifikate für Statusseiten](/docs/status-pages/branding-and-domains#ssl-zertifikate).

## Einem Ansturm standhalten

Eine Statusseite zieht den größten Ansturm an, während etwas ausgefallen ist, wenn die App ohnehin am stärksten ausgelastet ist. Das Ingress-Gateway nimmt der App diese Last ab:

- **Der Mikro-Cache für Statusseiten.** Das Gateway behält, was die App über eine für alle offene Statusseite antwortet, so viele Sekunden, wie die App erlaubt, beantwortet die nächsten Besucher selbst und liefert die Antwort weiter aus, während die App neu startet oder ausfällt. Es behält nichts von einer privaten Seite, einer Seite hinter einem Passwort oder Single Sign-On oder einer Seite mit einer IP-Zulassungsliste, und nichts, was mit einem `Authorization`-Header angefragt wurde. Die einzige Ausnahme ist das eingebettete Status-Badge einer Seite, das jeder mit seinem Link sehen darf: Ein Badge, das Sie ausschalten oder dessen Token Sie neu erzeugen, erscheint unter seinem alten Link noch bis zu 3 Minuten. Der Mikro-Cache ist standardmäßig eingeschaltet: `NGINX_STATUS_PAGE_PROXY_CACHE=false` in `config.env` oder `nginx.statusPageProxyCache.enabled: false` im Helm-Chart schaltet ihn aus.
- **Die eigenen Dateien der Seiten.** Das Gateway behält auch die Skripte, Stylesheets und Schriftarten der Seiten von OneUptime, deren Namen sich mit ihrem Inhalt ändern und die die App jedem ein Jahr lang zu behalten erlaubt, sodass die ersten Besuche eines Ansturms sie vom Gateway laden, auch während die App neu startet.
- **Eine Ratenbegrenzung pro Besucheradresse.** `NGINX_EDGE_RATE_LIMIT=true` in `config.env` oder `nginx.edgeRateLimit.enabled: true` im Helm-Chart begrenzt jede Besucheradresse auf 60 Anfragen pro Sekunde an die öffentlichen APIs von Statusseiten und Dashboards, plus 120 weitere auf einmal, und antwortet darüber hinaus mit `429`. `NGINX_EDGE_RATE_LIMIT_REQUESTS_PER_SECOND` und `NGINX_EDGE_RATE_LIMIT_BURST` bzw. `requestsPerSecond` und `burst` ändern die Zahlen. Schalten Sie sie nur dort ein, wo das Gateway die eigene Adresse jedes Besuchers sieht: Hinter einem Proxy oder Load Balancer, der sie verbirgt, teilen sich alle Besucher ein Limit. Siehe [Besucheradressen](/docs/installation/docker-compose#besucheradressen) und `nginx.service.externalTrafficPolicy` im Helm-Chart.

## Steuern, wer sich anmeldet

- **Single Sign-On.** Melden Sie Personen in jeder Edition mit SAML oder OpenID Connect über Ihren Identitätsanbieter an: siehe [SSO](/docs/identity/sso) und, für alle Projekte auf einmal, [Globales SSO](/docs/identity/global-sso). Ein Identitätsanbieter, der PIV- oder CAC-Anmeldedaten akzeptiert, bringt sie auf diesem Weg zu OneUptime.
- **SSO erzwingen.** Schalten Sie **SSO für die Anmeldung erfordern** für den ganzen Server unter **Admin Dashboard > Einstellungen > Single Sign-On** ein: Dann verlangt jedes Projekt SSO von allen außer den Master-Admins, und die Anmeldeseite bietet nur noch SSO an.
- **Anmeldelinks.** Die Anmeldeseite bietet an, Personen per E-Mail einen Link zu senden, der sie ohne ihr Passwort anmeldet; die Zwei-Faktor-Authentifizierung gilt weiterhin. Schalten Sie **Anmeldung mit einem per E-Mail gesendeten Link erlauben** unter **Admin Dashboard > Einstellungen > Authentifizierung** aus, um das Angebot von der Seite zu nehmen und bereits gesendete Links ungültig zu machen. Siehe [Mit einem per E-Mail gesendeten Link anmelden](/docs/introduction/your-account#mit-einem-per-e-mail-gesendeten-link-anmelden).
- **Zwei Faktoren.** Wer sich mit einem Passwort anmeldet, kann eine Authenticator-App oder einen Sicherheitsschlüssel als zweiten Faktor hinzufügen.
- **Zwei Faktoren für Master-Admins.** Schalten Sie **Zwei-Faktor-Authentifizierung für jeden Master-Administrator vorschreiben** unter **Admin Dashboard > Einstellungen > Authentifizierung** ein: Dann muss jeder Master-Admin, der sich mit einem Passwort oder einem per E-Mail gesendeten Link anmeldet, zusätzlich einen zweiten Schritt ausführen, auch wer erst später Master-Admin wird. Das Einschalten meldet die Master-Admins ab, die keinen zweiten Faktor haben, außer in der Sitzung, in der es eingeschaltet wurde, und jeder von ihnen richtet bei der nächsten Anmeldung eine Authenticator-App oder einen Sicherheitsschlüssel ein. Solange es eingeschaltet ist, kann kein Master-Admin seine eigene Zwei-Faktor-Authentifizierung ausschalten. Master-Admins, deren Konten über Single Sign-On angelegt wurden, sind ausgenommen: Deren Identitätsanbieter verlangt den zweiten Faktor. Nur wenn sie sich mit einem per E-Mail gesendeten Link anmelden, führen auch sie einen zweiten Schritt aus.
- **Konten.** Legen Sie Konten mit [SCIM](/docs/identity/scim) (Enterprise Edition) über Ihren Identitätsanbieter an und entfernen Sie sie dort, sodass jemand, der geht, den Zugang verliert, sobald sein Konto verschwindet.
- **Einladungsvorschläge.** Während Personen eine Adresse zum Einladen eingeben, schlägt OneUptime die Personen ihres eigenen Projekts vor, und jedes Konto auf dem Server bietet es nur Master-Admins an. Lassen Sie **Jedes Konto auf diesem Server vorschlagen** unter **Admin Dashboard > Einstellungen > Authentifizierung** ausgeschaltet, wenn der Server mehr als eine Organisation beherbergt: Eingeschaltet zeigt es jedem, der Personen zu einem Projekt einladen darf, Namen und E-Mail-Adresse jedes Kontos auf dem Server.
- **Beitreten ohne Einladung.** Wer einem Team hinzugefügt wird, nimmt zuerst eine Einladung an. Lassen Sie **Personen ohne Einladung zu Teams hinzufügen** unter **Admin Dashboard > Einstellungen > Authentifizierung** ausgeschaltet, wenn der Server mehr als eine Organisation beherbergt: Eingeschaltet kann jeder, der Personen zu einem Team hinzufügen darf, jedes Konto auf dem Server in sein Projekt holen, ohne dessen Inhaber zu fragen. Siehe [Personen ohne Einladung hinzufügen](/docs/permissions/inviting-people#personen-ohne-einladung-hinzufügen).
- **Sitzungen.** Begrenzen Sie mit [Sitzungsdauer](/docs/self-hosted/session-length) (Enterprise Edition), wie lange eine Anmeldung gilt und wie lange sie ungenutzt bleiben darf.
- **Geringste Rechte.** Geben Sie jeder Person, jedem Team und jedem API-Schlüssel nur die Berechtigungen, die nötig sind, und jedem API-Schlüssel ein Ablaufdatum. Siehe [Berechtigungen](/docs/permissions/index).

### Einen Master-Admin wieder hereinlassen

Ein Master-Admin, der seinen zweiten Schritt oder sein Passwort verloren hat, bittet einen anderen Master-Admin, beides zurückzusetzen. Den einzigen lässt ein Befehl wieder herein, der dort ausgeführt wird, wo OneUptime läuft:

:::tabs
@tab Docker Compose
Im Ordner, in dem OneUptime installiert wurde:

```bash
sh Scripts/Install/WithConfig.sh docker compose exec -T app oneuptime recover-admin you@example.com
```
@tab Kubernetes
```bash
kubectl exec deploy/<release>-app -n <namespace> -- oneuptime recover-admin you@example.com
```
:::

Der Befehl entfernt die Authenticator-Apps, Passkeys, Sicherheitsschlüssel und Backup-Codes des Kontos, beendet seine Sitzungen und gibt einen Link aus, über den ein neues Passwort gewählt wird. Der Link funktioniert einmal, innerhalb eines Tages, für jeden, der ihn hat. Wurde vorher ein zweiter Schritt verlangt, bleibt es dabei: Das Konto richtet bei der nächsten Anmeldung einen neuen ein. Der Befehl funktioniert nur für Master-Admins und wird im [Audit-Protokoll](/docs/configuration/audit-logs) (Enterprise Edition) ihrer Projekte festgehalten.

Beim eigenständigen Schnellstart führen Sie `docker compose -f compose.quickstart.yml exec -T app oneuptime recover-admin you@example.com` aus.

## Festhalten, was geschieht

- Schalten Sie [Audit-Protokolle](/docs/configuration/audit-logs) (Enterprise Edition) in jedem Projekt ein. Jeder Eintrag hält fest, wer gehandelt hat, was diese Person mit welcher Ressource getan hat, und die Änderung; niemand kann einen Eintrag bearbeiten oder löschen, und er wird 7 bis 180 Tage aufbewahrt.
- Senden Sie Einträge, sobald sie erfasst werden, an Ihr SIEM, Ihren Syslog-Empfänger oder Ihren Speicher, um sie länger aufzubewahren: siehe [Audit-Protokoll-Export](/docs/configuration/audit-log-export).
- Das Audit-Protokoll von Kubernetes sowie die Logs Ihres Load Balancers und Ihrer Nodes kommen von Ihrer Plattform.

## Geheimnisse in Ihrem Geheimnisspeicher aufbewahren

Geben Sie dem Chart die Passwörter und Schlüssel, die es braucht, als Kubernetes-Secrets, die Sie selbst anlegen, über die `existingSecret`-Werte und `externalSecrets` des Charts statt in `values.yaml`. [Geheimnisse](/docs/self-hosted/secrets) listet jedes davon auf, was eine Änderung daran kaputtmacht und wie Sie es rotieren. Rotieren Sie `encryptionSecret` nur mit dem dort beschriebenen Rotations-Job: Ein neuer Wert allein macht alle gespeicherten Anmeldedaten unlesbar. Bewahren Sie eine Kopie von `ENCRYPTION_SECRET` bei Ihren Backups auf: Ein Backup, das ohne diesen Schlüssel wiederhergestellt wird, liest alle darin gespeicherten Anmeldedaten als leer.

### Geheimnisse aus Dateien lesen

Jede dieser Einstellungen kann stattdessen aus einer Datei kommen. Setzen Sie `NAME_FILE` auf den Pfad der Datei, etwa `ENCRYPTION_SECRET_FILE=/run/secrets/encryption_secret`, und OneUptime liest `NAME` aus der Datei, ohne die Leerzeichen und Zeilenumbrüche drumherum:

- `ENCRYPTION_SECRET`, `ENCRYPTION_SECRET_PREVIOUS`, `ONEUPTIME_SECRET` und `REGISTER_PROBE_KEY`
- `CLICKHOUSE_PASSWORD` und die Passwörter von Valkey: `VALKEY_PASSWORD` und `VALKEY_SENTINEL_PASSWORD`
- Die E-Mail-Geheimnisse des Servers: `GLOBAL_EMAIL_SMTP_PASSWORD`, `GLOBAL_EMAIL_SMTP_OAUTH_CLIENT_SECRET`, `GLOBAL_EMAIL_SENDGRID_API_KEY`, `GLOBAL_EMAIL_AMAZON_SES_SECRET_ACCESS_KEY`, `GLOBAL_EMAIL_MAILGUN_API_KEY`, `GLOBAL_EMAIL_POSTMARK_SERVER_TOKEN` und `GLOBAL_EMAIL_RESEND_API_KEY`
- `GLOBAL_TWILIO_AUTH_TOKEN`, `VAPID_PRIVATE_KEY` und `LETS_ENCRYPT_ACCOUNT_KEY`
- `DATABASE_PASSWORD`, wie bisher

Sind sowohl `NAME` als auch `NAME_FILE` gesetzt, gewinnt die Datei. Beim Start nennt das Log von OneUptime jede Einstellung, die es aus einer Datei gelesen hat, und sagt, wann `NAME` einen anderen Wert hatte. Was eine Datei enthält, protokolliert es nie. Eine Datei, die es nicht lesen kann, oder eine leere Datei hält es an, und das Log nennt die Einstellung und die Datei.

### Docker Compose

`config.env` enthält jedes Passwort und jeden Schlüssel einer Docker-Compose-Installation, deshalb sollte nur ihr Eigentümer sie lesen können:

- `npm start` und das Installationsprogramm legen `config.env` so an, dass nur ihr Eigentümer sie lesen und schreiben kann (Modus `600`). Dasselbe tut `npm start` mit einer `config.env`, die Sie selbst aus `config.example.env` kopiert haben, bevor es die Geheimnisse hineinschreibt.
- `npm start` und `npm run doctor` warnen vor einer älteren `config.env`, die andere Benutzer des Servers lesen oder ändern können. Machen Sie sie mit `npm run doctor -- --fix` privat, oder mit:

```bash
chmod 600 config.env
```

- Führen Sie `npm start`, `npm run update`, `npm run doctor` und `npm run backup` als der Benutzer aus, dem `config.env` gehört, oder als root. Ein anderer Benutzer kann eine private `config.env` nicht lesen: `npm start`, `npm run update` und `npm run doctor` halten an und sagen, wem sie gehört und was auszuführen ist. Um die Installation einem anderen Benutzer zu übergeben, geben Sie ihm die Datei mit `sudo chown <user> config.env`.
- Kein Container liest `config.env`: `npm start` übergibt ihre Einstellungen an Docker Compose. Eine private `config.env` ändert nichts für OneUptime selbst.

Um ein Geheimnis ganz aus `config.env` herauszuhalten, geben Sie es der App als Docker-Secret. Für `ENCRYPTION_SECRET`:

:::steps
### Den Schlüssel in eine Datei schreiben

Schreiben Sie den Schlüssel, mit dem OneUptime läuft, in eine Datei, die nur die App lesen kann. Die App läuft als UID 1000. Behalten Sie denselben Schlüssel: Ein neuer kann nicht lesen, was OneUptime verschlüsselt hat.

```bash
sudo install -d -m 700 /etc/oneuptime
sh Scripts/Install/WithConfig.sh sh -c 'printf "%s\n" "$ENCRYPTION_SECRET"' | sudo tee /etc/oneuptime/encryption_secret > /dev/null
sudo chown 1000 /etc/oneuptime/encryption_secret
sudo chmod 400 /etc/oneuptime/encryption_secret
```

### Der App die Datei geben

Legen Sie `docker-compose.override.yml` neben `docker-compose.yml` an, oder ergänzen Sie Ihre um Folgendes:

```yaml title="docker-compose.override.yml"
services:
  app:
    secrets:
      - encryption_secret
  ingress:
    secrets:
      - encryption_secret
    environment:
      ENCRYPTION_SECRET_FILE: /run/secrets/encryption_secret
secrets:
  encryption_secret:
    file: /etc/oneuptime/encryption_secret
```

Der Ingress liest den Schlüssel nur, wenn er die App nicht nach seinen Zertifikaten fragen kann.

### OneUptime auf die Datei verweisen

Leeren Sie in `config.env` die Einstellung `ENCRYPTION_SECRET` und nennen Sie die Datei:

```ini title="config.env"
ENCRYPTION_SECRET=
ENCRYPTION_SECRET_FILE=/run/secrets/encryption_secret
```

### OneUptime neu starten

```bash
npm start
```

Die App sagt, woher sie den Schlüssel gelesen hat:

```bash
sh Scripts/Install/WithConfig.sh docker compose logs app | grep ENCRYPTION_SECRET_FILE
```

Der Befehl gibt `ENCRYPTION_SECRET is read from /run/secrets/encryption_secret, the file ENCRYPTION_SECRET_FILE names.` aus.
:::

Bewahren Sie eine Kopie des Schlüssels bei Ihren Backups auf: `npm run backup` sichert die Datenbank, und eine wiederhergestellte Datenbank braucht dasselbe `ENCRYPTION_SECRET`.

Um einen Schlüssel zu rotieren, der in einer Datei liegt, ohne den alten Schlüssel wieder in `config.env` einzutragen, kopieren Sie den alten Schlüssel in eine zweite Geheimnisdatei, binden Sie sie für die App ein und setzen Sie `ENCRYPTION_SECRET_PREVIOUS_FILE` in `config.env` auf ihren Pfad, solange die Rotation läuft.

`VAPID_PRIVATE_KEY`, `LETS_ENCRYPT_ACCOUNT_KEY`, `GLOBAL_TWILIO_AUTH_TOKEN` und die `GLOBAL_EMAIL_`-Geheimnisse ziehen auf dieselbe Weise um, ohne den Ingress: Nur die App liest sie. Behalten Sie `ONEUPTIME_SECRET`, `REGISTER_PROBE_KEY`, `CLICKHOUSE_PASSWORD` und `VALKEY_PASSWORD` in `config.env`: Der Ingress, die Sonden sowie das ClickHouse und das Valkey, die Docker Compose betreibt, lesen sie ebenfalls von dort.

### Kubernetes

Das Chart gibt jedem Pod seine Geheimnisse aus Kubernetes-Secrets. Um sie stattdessen aus Ihrem Geheimnisspeicher zu lesen, binden Sie sie mit dem [Secrets Store CSI Driver](https://secrets-store-csi-driver.sigs.k8s.io/) und seinem Provider für Ihren Speicher als Dateien ein: HashiCorp Vault, AWS Secrets Manager, Azure Key Vault oder Google Secret Manager. Richten Sie dann `NAME_FILE` auf jede Datei.

Legen Sie im Namespace des Releases eine `SecretProviderClass` namens `oneuptime-secrets` an, die den Schlüssel in eine Datei namens `encryption-secret` legt. Ergänzen Sie dann `values.yaml` um:

```yaml title="values.yaml"
extraVolumes:
  - name: oneuptime-secrets
    csi:
      driver: secrets-store.csi.k8s.io
      readOnly: true
      volumeAttributes:
        secretProviderClass: oneuptime-secrets
extraVolumeMounts:
  - name: oneuptime-secrets
    mountPath: /mnt/secrets
    readOnly: true
extraEnv:
  - name: ENCRYPTION_SECRET_FILE
    value: /mnt/secrets/encryption-secret
```

`extraVolumes`, `extraVolumeMounts` und `extraEnv` auf oberster Ebene erreichen jeden Dienst, der diese Geheimnisse liest, sodass jeder denselben Schlüssel liest. Das Chart setzt `ENCRYPTION_SECRET` weiterhin aus seinem Secret: Die Datei gewinnt, und das Log jedes Pods nennt die Datei beim Start.

Um einen aus Ihrem Geheimnisspeicher eingebundenen Schlüssel zu rotieren, ohne den alten Schlüssel in ein Kubernetes-Secret zu kopieren, binden Sie den alten Schlüssel als zweite Datei ein (etwa `/mnt/secrets/encryption-secret-previous`) und setzen Sie `encryptionSecretRotation.previousSecret.file` auf ihren Pfad. Das Chart setzt `ENCRYPTION_SECRET_PREVIOUS_FILE` in jedem Pod und im Rotations-Job.

Mit `ONEUPTIME_SECRET_FILE` lesen `helm test`, der doctor-CronJob und der CloudNativePG-Backup-Bericht den Cluster-Schlüssel aus derselben Datei, deshalb bindet das Chart das Volume, das sie enthält, auch in ihre Pods ein. Die beiden CronJobs laufen unter eigenen Service Accounts, `<release>-doctor` und `<release>-postgresql-cnpg-backup-report`: Ein Speicher, der Service Accounts nach Namen zulässt, muss auch diese zulassen.

Legen Sie den Schlüssel, mit dem die Installation läuft, in Ihren Speicher. Ein neuer Schlüssel kann nicht lesen, was OneUptime verschlüsselt hat. Dies gibt den Schlüssel aus, den das Chart erzeugt hat:

```bash
kubectl get secret <release>-secrets -n <namespace> -o jsonpath='{.data.encryption-secret}' | base64 -d
```

Verwenden Sie bei HashiCorp Vault dessen CSI-Provider. Der Vault Agent Injector braucht Annotationen an jedem Pod, die Sie mit dem Chart nicht hinzufügen können. Die Passwörter der Datenbanken, die das Chart betreibt, bleiben in den Secrets des Charts: Die Datenbanken lesen sie von dort.

## Ruhende Daten schützen

OneUptime hält die Konfiguration und die Job-Warteschlangen in PostgreSQL, die Telemetrie in ClickHouse und den Cache in Valkey. Verschlüsseln Sie die Volumes, die sie verwenden, mit Ihrer Speicherplattform. Sichern Sie sie und testen Sie Wiederherstellungen: Die Enterprise Edition sichert PostgreSQL und ClickHouse in S3-kompatiblen Speicher, den Sie betreiben, wie [Backups](/docs/installation/backups) beschreibt.

ClickHouse führt außerdem eigene Aufzeichnungen. Es schreibt jede Abfrage, die es ausführt, mit eingesetzten Werten in `system.query_log`, und auf den Log-Stufen `debug` und `trace` schreibt es die Bedingungen, die es plant, in sein Server-Log und in `system.text_log`. Die Sicherheitsscans senden die Wörter, nach denen sie suchen, so, dass keine dieser Aufzeichnungen sie enthält, auf jeder Log-Stufe. Die Lesevorgänge, die Werte einer Person vergleichen, senden sie auf dieselbe Weise, und in einem Cluster bleiben sie auch aus der Abfrage heraus, die jeder Shard erhält und festhält: eine Adresse, nach der jemand sucht, neben dem Token, hinter dem eine Scrub-Regel sie verbirgt, die E-Mails, Adressen, URLs und Hashes eines Sicherheitsfalls, die in Threat Intelligence nachgeschlagenen Werte, die Einträge einer Beobachtungsliste, die Adressen, deren Netzwerkverkehr gelesen wird, ein Metrikname, der einen Wert enthält, und die Muster eines Datentyps, Ihre eigenen eingeschlossen. Wenn Sie ClickHouse auf seinen älteren Analyzer stellen (`enable_analyzer = 0`), können die `trace`-Zeilen mancher Versionen, darunter 24.8, noch einen Wert zeigen, den einer dieser Lesevorgänge über einen Index nachschlägt. Andere Lesevorgänge senden ihre Werte so, wie sie sind, etwa den Text einer Log-Suche oder eine in einen Filter eingegebene Adresse. Das eigene ClickHouse von OneUptime protokolliert auf `warning` und bewahrt seine Systemlogs für begrenzte Zeit auf. Wenn Sie Ihr eigenes ClickHouse betreiben, tun Sie dasselbe: Setzen Sie `<logger><level>warning</level></logger>` und eine TTL auf `system.query_log` und `system.text_log`, wie es die Dateien in [Clickhouse/config.d](https://github.com/OneUptime/oneuptime/tree/main/Clickhouse/config.d) tun.

## Patchen

Prüfen Sie jedes Release, bevor es läuft, wie [Lieferkettensicherheit](/docs/self-hosted/supply-chain-security) zeigt, und lesen Sie seine Hinweise unter [Aktualisierung](/docs/installation/upgrading). OneUptime veröffentlicht seine Sicherheitshinweise auf GitHub; in einem Netzwerk ohne Internetzugang kann die [Update-Prüfung](/docs/self-hosted/update-checks) sie von einem Spiegel lesen und Ihren Master-Admins mitteilen, wenn einer die Version betrifft, die Sie betreiben.

Das Ingress-Gateway betreibt nginx, das OneUptime in sein `nginx`-Image einbaut, sodass die Sicherheitskorrekturen von nginx Sie mit den Releases von OneUptime erreichen. So sehen Sie, welches nginx Ihr Gateway betreibt (bei Docker Compose aus dem Ordner, in dem Sie OneUptime installiert haben):

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec ingress nginx -v
```
@tab Kubernetes
```bash
kubectl exec -n <namespace> deploy/<release>-nginx -- nginx -v
```
:::

### HTTP/2 ausschalten, bis Sie aktualisieren können

Das Gateway spricht HTTP/2 auf dem HTTPS-Port der eigenen Adresse Ihrer Installation nur, wenn es TLS für diese Adresse selbst terminiert, mit einem Let's-Encrypt-Zertifikat (`PROVISION_SSL=true` bei Docker Compose, `ssl.provision: true` bei Kubernetes) oder Ihrem eigenen (`SSL_CERTIFICATE_FILE`, `ssl.certificate.existingSecret`), und ohne TLS auf seinem Port für OTLP über gRPC, 4317. Wenn ein eigener Load Balancer oder Ingress TLS davor terminiert, spricht das Gateway auf dem HTTPS-Port nur HTTP/1.1.

Wenn nginx also eine Schwachstelle in HTTP/2 behebt und Sie OneUptime noch nicht aktualisieren können, schalten Sie HTTP/2 auf einem Gateway ab, das TLS terminiert. Das Upgrade ist die Lösung, und diese Einstellung schließt HTTP/2, bis Sie es durchführen können. So hat nginx 1.30.7 CVE-2026-123007 und CVE-2026-123633 behoben, mit denen jeder, der das Gateway erreicht, dessen Worker-Prozesse zum Absturz bringen und darin möglicherweise Code ausführen konnte. Ein Gateway mit einem älteren nginx hat beide Schwachstellen und stammt aus einem Release, das diese Einstellung noch nicht hat: Aktualisieren Sie es.

:::tabs
@tab Docker Compose
```bash title="config.env"
NGINX_HTTP2=off
```

Erstellen Sie die Container dann mit der neuen `config.env` neu:

```bash
npm run start
```
@tab Kubernetes
```yaml title="values.yaml"
nginx:
  http2: false
```

Wenden Sie den Wert dann an:

```bash
helm upgrade my-oneuptime oneuptime/oneuptime -f values.yaml
```
:::

Das Log des Gateways meldet dann `HTTP/2 is off`. Eine Anfrage, die HTTP/2 verlangt, erhält HTTP/1.1: Dies gibt `1.1` aus, solange HTTP/2 aus ist, und `2`, solange es an ist.

```bash
curl -s -o /dev/null -w '%{http_version}\n' --http2 https://oneuptime.example.com
```

- **Was nicht mehr funktioniert.** OTLP über gRPC an die Adresse Ihrer Installation. gRPC braucht HTTP/2, deshalb lehnt das Gateway die Verbindung eines Exporters ab, und der Exporter meldet einen TLS-Fehler zum Anwendungsprotokoll. OTLP über HTTP funktioniert weiter, und Browser wechseln zu HTTP/1.1.
- **Wie lange es gilt.** Bis Sie es zurücksetzen: `NGINX_HTTP2=on` oder `nginx.http2: true` bei Kubernetes. Neustarts und Upgrades behalten die Einstellung bei, setzen Sie sie also zurück, sobald Ihr Gateway ein korrigiertes nginx betreibt. Bis dahin melden `npm start` und `npm run doctor` bei Docker Compose sowie `helm install` und `helm upgrade` bei Kubernetes, dass HTTP/2 aus ist.
- **Was es nicht behebt.** Alles außerhalb von HTTP/2. nginx 1.30.7 hat auch CVE-2026-118899 behoben, einen Denial of Service über TLS 1.3, der jeden HTTPS-Listener mit einem Zertifikat erreicht, auch die von Statusseiten mit eigener Domain. Das behebt nur ein Upgrade.

## Kryptografie und FIPS 140

Die Images von OneUptime sind keine nach FIPS 140 validierten Builds. Seine Dienste sind mit den kryptografischen Bibliotheken gebaut, die sie verwenden, etwa OpenSSL und AWS-LC, und keine davon ist ein nach FIPS 140 validiertes Modul. PostgreSQL, ClickHouse und Valkey verwenden ihre eigenen kryptografischen Bibliotheken. Ihre Nodes im FIPS-Modus zu betreiben ändert nichts an dem, was in den Containern läuft.

Wo nach FIPS 140 validierte Kryptografie verlangt wird:

- Terminieren Sie TLS von außerhalb des Clusters an einem Load Balancer oder Ingress-Controller, der ein validiertes Modul verwendet, und halten Sie das interne Netzwerk des Clusters innerhalb Ihrer Systemgrenze.
- Verschlüsseln Sie die Volumes der Datenbanken mit dem validierten Modul Ihrer Speicherplattform.
- Sprechen Sie mit [OneUptime](mailto:sales@oneuptime.com) über Ihre Anforderungen.

### Post-Quanten-Kryptographie (hybrider TLS-1.3-Schlüsselaustausch)

Wenn OneUptimes nginx-Ingress TLS terminiert (für Statusseiten auf eigenen Domains oder für die Adresse Ihrer Installation mit `PROVISION_SSL=true` / `SSL_CERTIFICATE_FILE`), verwendet er standardmäßig `TLSv1.2 TLSv1.3` und priorisiert hybride Post-Quanten-ML-KEM-Schlüsselaustauschgruppen vor klassischem ECDHE-Fallback:

- **Standard-Hybridgruppen:** `X25519MLKEM768`, `SecP256r1MLKEM768` und `SecP384r1MLKEM1024` (NIST FIPS 203 ML-KEM kombiniert mit klassischem X25519 / NIST P-256 / P-384), mit automatischem Fallback auf `X25519`, `prime256v1`, `secp384r1` und `secp521r1` für Clients, die keine Hybridgruppen ankündigen.
- **Striktes TLS 1.3 oder eigene Gruppen:** Setzen Sie `NGINX_SSL_PROTOCOLS="TLSv1.3"` (`nginx.sslProtocols: "TLSv1.3"` in Helm), um TLS 1.2 abzulehnen, oder überschreiben Sie `NGINX_SSL_ECDH_CURVE` (`nginx.sslEcdhCurve` in Helm), um die OpenSSL-Gruppenliste anzupassen. Veraltete Protokolle (`TLSv1`, `TLSv1.1`, `SSLv3`) werden niemals akzeptiert. Der Ingress bietet nur die Gruppen an, die das OpenSSL kennt, gegen das sein nginx gelinkt ist, in Ihrer Reihenfolge, und sein Log nennt jede, die er ausgelassen hat, etwa die ML-KEM-Gruppen vor OpenSSL 3.5 oder einen Tippfehler: Kennt es keine davon, bietet er `auto` an, die eigene Wahl von OpenSSL.
- **Beobachtbarkeit und Prüfung:** Jede HTTPS-Zeile im Ingress-Zugriffsprotokoll erfasst `tls_proto`, `tls_cipher` und `tls_group` (`$ssl_curve`), sodass Sie prüfen können, welcher Anteil des Datenverkehrs hybrides ML-KEM statt klassischem ECDHE aushandelt. Sie können einen Live-Endpunkt auch mit OpenSSL 3.5+ testen:

```bash
openssl s_client -connect oneuptime.example.com:443 -tls1_3 -groups X25519MLKEM768 </dev/null 2>&1 | grep -E 'Protocol|Cipher|Negotiated TLS1\.3 group'
```

Dies schützt die TLS-1.3-Schlüsselvereinbarung vor Harvest-now-decrypt-later-Angriffen. X.509-Serverzertifikate bleiben klassisch (ECDSA/RSA), bis öffentliche CAs und Browser Post-Quanten-Signaturen standardisieren, und der obige FIPS-140-Hinweis gilt weiterhin.

## Checkliste

| Anforderung | Wo sie erfüllt wird |
| --- | --- |
| Container laufen ohne root, ohne Rechteausweitung, mit entzogenen Capabilities | Die Standardwerte des Helm-Charts, und `platform.preset: restricted` für die Datenbanken und den globalen Runner |
| Keine ausgehenden Verbindungen, die nicht nötig sind | Die Air-Gapped-Werte und Ihre Netzwerkrichtlinien |
| Verschlüsselte Übertragung | TLS an Ihrem Load Balancer oder Ingress |
| Zentrale Anmeldung, Multi-Faktor-Authentifizierung | SSO mit **SSO für die Anmeldung erfordern**, die Faktoren Ihres Identitätsanbieters |
| Lebenszyklus von Konten | SCIM von Ihrem Identitätsanbieter |
| Sitzungslimits | Sitzungsdauer |
| Manipulationssicherer Audit-Trail, zentral aufbewahrt | Audit-Protokolle und Audit-Protokoll-Export |
| Software aus bekannter Quelle | Signaturen von Images und Chart, SBOMs, Schwachstellenberichte |
| Geheimnisse außerhalb lesbarer Dateien | `config.env` nur für ihren Eigentümer lesbar; `NAME_FILE`-Einstellungen mit Docker-Secrets oder einem CSI-Volume für Geheimnisse |
| Nach FIPS 140 validierte Kryptografie | Ihr Load Balancer, Ingress und Speicher, wie oben |

## Nächste Schritte

:::cards
- [NIST SP 800-53-Zuordnung](/docs/self-hosted/nist-800-53): Jede Kontrollfamilie, was OneUptime abdeckt, was bei Ihnen bleibt.
- [Lieferkettensicherheit](/docs/self-hosted/supply-chain-security): Jedes Image und das Chart prüfen, bevor sie laufen.
- [Air-Gapped-Installation](/docs/installation/air-gapped): Ein Release in ein Netzwerk ohne Internet bringen.
:::
