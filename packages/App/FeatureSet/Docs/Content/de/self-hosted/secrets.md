# Geheimnisse

Ein selbst gehostetes OneUptime speichert seine Anmeldedaten verschlüsselt, mit einem einzigen Schlüssel: `ENCRYPTION_SECRET`. Bewahren Sie eine Kopie davon bei Ihren Backups auf: Ein Backup, das ohne ihn wiederhergestellt wird, liest alle darin gespeicherten Anmeldedaten als leer. Diese Seite listet jedes Geheimnis einer Installation auf, was es schützt, was nach einer Änderung daran nicht mehr funktioniert und wie Sie es ändern.

:::cards
- [ENCRYPTION_SECRET](#encryption_secret): Was es schützt und wo es gesetzt wird.
- [Wie OneUptime es prüft](#wie-oneuptime-es-prüft): Ein bekannter Text in der Datenbank, bei jedem Start gelesen.
- [Wenn es nicht passt](#wenn-encryption_secret-nicht-zur-datenbank-passt): Setzen Sie es auf den Wert zurück, mit dem die Daten geschrieben wurden.
- [ENCRYPTION_SECRET rotieren](#encryption_secret-rotieren): Ein Befehl mit Docker Compose, ein Job auf Kubernetes.
- [Die anderen Geheimnisse](#die-anderen-geheimnisse): Der Cluster-Schlüssel, Sonden- und Runner-Schlüssel, Datenspeicher-Passwörter, VAPID- und Let's-Encrypt-Schlüssel.
:::

## ENCRYPTION_SECRET

`ENCRYPTION_SECRET` verschlüsselt alle Anmeldedaten, die OneUptime speichert: die SMTP-, Twilio- und E-Mail-Anbieter-Einstellungen des Servers, die Client-Secrets für Single Sign-On, Monitor-Geheimnisse, Workflow-Variablen, Integrations-Tokens und die privaten Schlüssel der Zertifikate, die OneUptime von Let's Encrypt erhält. Es ist auch der Schlüssel jedes Passwort-Hashes und des Hashes, über den jeder API-, Sonden-, Runner-, Agent- und Ingestion-Schlüssel nachgeschlagen wird.

| Installation | Wo es gesetzt wird |
| --- | --- |
| Docker Compose | `ENCRYPTION_SECRET` in `config.env`. `npm start` gibt ihm bei einer neuen Installation einen zufälligen Wert. |
| Kubernetes | `encryptionSecret` in Ihren Helm-Werten, der Schlüssel `encryption-secret` des Secrets `<release>-secrets`, das das Chart anlegt, oder `externalSecrets.encryptionSecret` für ein eigenes Secret. |

Ändern Sie es auf einer Installation, die Anmeldedaten speichert, nie, indem Sie nur den Wert bearbeiten: Alle Anmeldedaten werden dann als leer gelesen. [Rotieren Sie es](#encryption_secret-rotieren) stattdessen.

## Wie OneUptime es prüft

Die Datenbank enthält einen bekannten Text, den OneUptime bei seinem ersten Start mit `ENCRYPTION_SECRET` verschlüsselt. Jeder Start liest ihn, mit einer einzigen Entschlüsselung:

- **Er lässt sich entschlüsseln**: Es gibt nichts zu melden.
- **Er lässt sich nicht entschlüsseln**: OneUptime startet nicht, sodass nichts mit dem falschen Schlüssel geschrieben wird. Sein Log nennt den Grund, in einer Zeile bei jedem `LOG_LEVEL` außer `OFF`, und ebenso `npm run doctor` und `diagnose.sh`.

Eine Installation, die vor dieser Prüfung ein Release betrieben hat, hat noch keinen bekannten Text. Ihr erster Start liest stattdessen eine Stichprobe der Anmeldedaten, die sie speichert, und schreibt den bekannten Text nur, wenn sich jede davon mit `ENCRYPTION_SECRET` entschlüsseln lässt. Ist das nicht der Fall, sagen die Seite **OneUptime-Zustand** des Admin-Dashboards und das Log, dass `ENCRYPTION_SECRET` nicht der Schlüssel ist, und OneUptime startet trotzdem.

`npm run restore` prüft ein Backup auf dieselbe Weise, bevor es etwas ändert, und die Wiederherstellung der Enterprise Edition lässt Sie ein Kästchen ankreuzen, bevor sie ein Backup wiederherstellt, das mit einem anderen `ENCRYPTION_SECRET` erstellt wurde.

## Wenn ENCRYPTION_SECRET nicht zur Datenbank passt

OneUptime meldet:

> ENCRYPTION_SECRET ist nicht der Schlüssel, mit dem diese Datenbank verschlüsselt wurde: Gespeicherte Anmeldedaten werden als leer gelesen, Anmeldungen mit Passwort schlagen fehl, und API-, Sonden- und Ingestion-Schlüssel stimmen nicht überein.

Das passiert, wenn sich `ENCRYPTION_SECRET` geändert hat, nachdem die Daten geschrieben wurden: ein Umzug auf einen neuen Server mit einer neuen `config.env`, ein Backup, das auf einer anderen Installation wiederhergestellt wurde, eine Neuinstallation mit Helm, die ein neues Secret `<release>-secrets` angelegt hat, oder ein Tippfehler.

:::steps
### Den Wert finden, mit dem die Daten geschrieben wurden

Suchen Sie in Ihrem Backup von `config.env`, in Ihrem Secret Manager oder im Secret des Releases, das die Daten geschrieben hat:

```bash
kubectl get secret <release>-secrets -n <namespace> -o jsonpath='{.data.encryption-secret}' | base64 -d
```

Beim [eigenständigen Schnellstart](/docs/installation/docker-compose#eigenständiger-schnellstart-ohne-klonen-ohne-nodejs) suchen Sie in Ihrem Backup seiner `.env`, falls diese `ENCRYPTION_SECRET` gesetzt hat, oder in `oneuptime-secrets.tar`, [seinem Backup](/docs/installation/docker-compose#den-schnellstart-sichern) des Volumes `server-secrets`, in dem der Schnellstart den Schlüssel aufbewahrt. Dieser Befehl gibt ihn aus dem Backup aus:

```bash
tar -x -O -f oneuptime-secrets.tar oneuptime-secrets/ENCRYPTION_SECRET
```

### ENCRYPTION_SECRET auf diesen Wert zurücksetzen

Mit Docker Compose tragen Sie ihn in `config.env` ein und führen `npm start` aus. Mit Kubernetes setzen Sie `encryptionSecret` (oder das Secret, das Sie dem Chart geben) auf ihn und führen `helm upgrade` aus. Wenn `ENCRYPTION_SECRET_FILE` eine Datei nennt, liest OneUptime den Schlüssel stattdessen aus dieser Datei, und nur beim Start: Tragen Sie den Wert in diese Datei ein, oder in den Secret Manager, aus dem sie stammt, und starten Sie OneUptime dann neu (`npm start` oder `kubectl rollout restart deployment -n <namespace>`).

Beim eigenständigen Schnellstart tragen Sie ihn als `ENCRYPTION_SECRET` in die `.env` neben `compose.quickstart.yml` ein und führen `docker compose -f compose.quickstart.yml up -d --force-recreate app ingress` aus: Sein `init-secrets` schreibt ihn in das Volume `server-secrets`, bevor OneUptime startet.
:::

Ohne diesen Wert lassen sich die gespeicherten Anmeldedaten nicht zurücklesen. Um OneUptime trotzdem mit dem Schlüssel zu starten, den es hat, setzen Sie `ALLOW_ENCRYPTION_SECRET_MISMATCH=true`: mit Docker Compose in `config.env`, mit Kubernetes in `extraEnv` des Charts:

```yaml title="values.yaml"
extraEnv:
  - name: ALLOW_ENCRYPTION_SECRET_MISMATCH
    value: "true"
```

Beim eigenständigen Schnellstart setzen Sie `ALLOW_ENCRYPTION_SECRET_MISMATCH=true` in der `.env` neben `compose.quickstart.yml` und führen dann `docker compose -f compose.quickstart.yml up -d` aus.

OneUptime startet dann, meldet bei jedem Start, dass der Schlüssel nicht passt, und verschlüsselt alles, was es von da an schreibt, mit dem Schlüssel, den es hat. Geben Sie alle gespeicherten Anmeldedaten erneut ein, und erstellen Sie neue API-, Sonden- und Ingestion-Schlüssel. Entfernen Sie die Einstellung wieder, sobald `ENCRYPTION_SECRET` stimmt: Eine Mischung von Werten unter zwei Schlüsseln lässt sich schwerer retten als Werte unter nur einem davon. Ist der Schlüssel, mit dem die Daten geschrieben wurden, endgültig verloren, schließen Sie stattdessen mit einem bewussten Schritt ab: Machen Sie den Schlüssel, den OneUptime hat, zu dem der Datenbank. Der Schritt bittet Sie, `adopt` einzugeben, schreibt die Schlüsselprüfung der Datenbank mit diesem Schlüssel, sodass OneUptime ihn wieder bei jedem Start prüft, und listet die gespeicherten Werte, die sich damit noch nicht entschlüsseln lassen, nach Tabelle, Spalte und Zeile auf: Das sind die Anmeldedaten, die Sie erneut eingeben. Entfernen Sie dann die Einstellung, und der Befund **Verschlüsselungsgeheimnis** auf **OneUptime-Zustand** verschwindet:

:::tabs
@tab Docker Compose
Sehen Sie sich im Ordner, in dem OneUptime installiert wurde, zuerst an, was aufgelistet wird, und machen Sie den Schlüssel dann zu dem der Datenbank:

```bash
npm run adopt-encryption-secret
npm run adopt-encryption-secret -- --apply
```

Entfernen Sie dann `ALLOW_ENCRYPTION_SECRET_MISMATCH` aus `config.env` und führen Sie `npm start` aus.
@tab Kubernetes
Klicken Sie bei diesem Befund auf **ENCRYPTION_SECRET übernehmen**. Bei einer großen Datenbank kann seine Liste nach 20 Sekunden abbrechen: Der Probelauf in einem App-Pod listet jeden Wert auf und ändert nichts:

```bash
kubectl exec deploy/<release>-app -n <namespace> -- oneuptime adopt-encryption-secret --database-only
```

Entfernen Sie dann `ALLOW_ENCRYPTION_SECRET_MISMATCH` aus `extraEnv` und führen Sie `helm upgrade` aus.
:::

Beim eigenständigen Schnellstart klicken Sie bei diesem Befund auf **ENCRYPTION_SECRET übernehmen**, entfernen dann `ALLOW_ENCRYPTION_SECRET_MISMATCH` aus der `.env` neben `compose.quickstart.yml` und führen `docker compose -f compose.quickstart.yml up -d` aus.

## ENCRYPTION_SECRET rotieren

Rotieren Sie `ENCRYPTION_SECRET`, wenn es noch der Platzhalter ist, den `config.example.env` mitliefert, oder wenn es nach außen gelangt sein könnte. Eine Rotation führt OneUptime mit dem neuen Schlüssel als `ENCRYPTION_SECRET` und dem alten als `ENCRYPTION_SECRET_PREVIOUS` aus und verschlüsselt dann jeden gespeicherten Wert mit dem neuen Schlüssel neu:

- Solange `ENCRYPTION_SECRET_PREVIOUS` gesetzt ist, liest OneUptime, was einer der beiden Schlüssel verschlüsselt hat, und schreibt nur mit dem neuen. So läuft es die ganze Zeit weiter, und ein Pod, der zwischendurch neu startet, liest alles.
- Alle gespeicherten Anmeldedaten werden mit dem Schlüssel entschlüsselt, der sie geschrieben hat, und neu verschlüsselt, Tabelle für Tabelle, in kleinen Stapeln. Die Hashes, über die Sonden-, Runner-, Agent-, Ingestion-, Monitor- und Workflow-Schlüssel nachgeschlagen werden, werden aus den Schlüsseln selbst neu erzeugt, sodass diese weiter funktionieren.
- Passwörter, API-Schlüssel, der Master-API-Schlüssel, SCIM-Bearer-Tokens und die Geheimnisse von Sperrlisten-Feeds werden nur als Hash des Schlüssels gespeichert, nie als Text, und lassen sich daher nicht neu verschlüsseln. Solange `ENCRYPTION_SECRET_PREVIOUS` gesetzt ist, funktioniert jedes davon weiter und wird bei seiner ersten Verwendung mit dem neuen Schlüssel neu gehasht.
- Alle Benutzer werden abgemeldet, weil Anmelde-Tokens mit `ENCRYPTION_SECRET` signiert werden, und alle Backup-Codes der Zwei-Faktor-Authentifizierung funktionieren nicht mehr: Benutzer melden sich erneut an und erstellen neue Backup-Codes. Bereits gesendete Links zum Zurücksetzen des Passworts und zur Bestätigung funktionieren ebenfalls nicht mehr.
- Ausnahmen, Sicherheitserkennungen und die Episoden, die private Vorfälle und Warnungen eröffnen, werden nach Fingerabdrücken gruppiert, die mit `ENCRYPTION_SECRET` gebildet werden: Was nach der Rotation eintrifft, beginnt neue Gruppen, statt sich denen von vorher anzuschließen. Eine Suche nach den Sitzungswiedergaben eines Endbenutzers findet die vor der Rotation aufgezeichneten Sitzungen nur, solange `ENCRYPTION_SECRET_PREVIOUS` gesetzt ist. Eine Löschanfrage nach Benutzer löscht die Sitzungen der Person von vor und nach der Rotation, gleich welchen ihrer Schlüssel sie nennt.
- Backups, die vor der Rotation erstellt wurden, lassen sich nur mit dem alten Schlüssel wiederherstellen. Bewahren Sie ihn bei ihnen auf.

Ein Probelauf ändert nichts: Er zählt die Zeilen, die verschlüsselte Werte enthalten, prüft, ob sich eine Stichprobe davon mit dem alten Schlüssel entschlüsseln lässt, und listet die API-Schlüssel und SCIM-Tokens auf, die noch nicht neu gehasht wurden, sowie die Zahl der Benutzer, die sich seitdem nicht angemeldet haben. Eine Rotation, die mittendrin anhält, aus welchem Grund auch immer, wird auf dieselbe Weise erneut ausgeführt und macht weiter: Was sie bereits neu verschlüsselt hat, liest sich mit dem neuen Schlüssel und bleibt, wie es ist.

:::tabs
@tab Docker Compose
:::steps
### Sehen, was eine Rotation tut

Im Ordner, in dem OneUptime installiert wurde:

```bash
npm run rotate-encryption-secret
```

Der Befehl hält an, ohne etwas zu ändern, wenn `ENCRYPTION_SECRET` nicht der Schlüssel ist, mit dem die Datenbank verschlüsselt wurde.

### Mit einem Befehl rotieren

```bash
npm run rotate-encryption-secret -- --apply
```

Der Befehl fragt nach, bevor er beginnt. Dann kopiert er `config.env` daneben, gibt `ENCRYPTION_SECRET` einen neuen zufälligen Wert und `ENCRYPTION_SECRET_PREVIOUS` den alten, startet OneUptime mit beiden neu und verschlüsselt jeden gespeicherten Wert mit dem neuen Schlüssel neu.

Wird `ENCRYPTION_SECRET` aus einer Datei gelesen (`ENCRYPTION_SECRET_FILE`), ändert `npm run rotate-encryption-secret -- --apply` nichts und gibt die Schritte aus, mit denen Sie den Schlüssel rotieren, ohne den alten oder den neuen in `config.env` einzutragen: Kopieren Sie den aktuellen Schlüssel in eine zweite Geheimnisdatei, binden Sie sie für die App ein, setzen Sie `ENCRYPTION_SECRET_PREVIOUS_FILE` in `config.env` auf ihren Pfad, legen Sie einen neuen Schlüssel (`openssl rand -hex 32`) in die Datei, die `ENCRYPTION_SECRET_FILE` nennt, und führen Sie dann `npm run rotate-encryption-secret -- --apply` erneut aus. Sobald die Rotation keinen API-Schlüssel und kein SCIM-Token mehr neu hashen muss, entfernen Sie `ENCRYPTION_SECRET_PREVIOUS_FILE` aus `config.env`, löschen Sie die Datei mit dem alten Schlüssel und führen Sie `npm start` aus.

### Den alten Schlüssel aus config.env entfernen

Führen Sie `npm run rotate-encryption-secret` von Zeit zu Zeit erneut aus. Sobald der Befehl keinen API-Schlüssel und kein SCIM-Token mehr auflistet, das noch neu gehasht werden muss, oder Sie für die aufgelisteten neue erstellt haben, entfernen Sie `ENCRYPTION_SECRET_PREVIOUS` aus `config.env` und führen `npm start` aus. Ein Benutzer, der sich bis dahin nicht angemeldet hat, meldet sich an, nachdem er sein Passwort zurückgesetzt hat. Solange die Rotation nicht abgeschlossen ist, startet OneUptime nicht ohne den alten Schlüssel: Tragen Sie ihn wieder ein und führen Sie die Rotation erneut aus.
:::
@tab Kubernetes
:::steps
### Den alten Schlüssel in einem Secret aufbewahren

Kopieren Sie den Wert, mit dem das Release läuft, in ein eigenes Secret. Mit dem Secret des Charts:

```bash
kubectl create secret generic oneuptime-encryption-secret-previous -n <namespace> \
  --from-literal=encryption-secret="$(kubectl get secret <release>-secrets -n <namespace> -o jsonpath='{.data.encryption-secret}' | base64 -d)"
```

Liegt der Schlüssel in einer Datei, die `ENCRYPTION_SECRET_FILE` nennt (zum Beispiel eingebunden aus einem Secrets-Store-CSI-Volume), müssen Sie den alten Schlüssel nicht in ein Kubernetes-Secret kopieren: Legen Sie ihn in eine zweite Datei im selben Geheimnisspeicher (etwa `/mnt/secrets/encryption-secret-previous`), und richten Sie `encryptionSecretRotation.previousSecret.file` im nächsten Schritt darauf.

### Die Pods mit beiden Schlüsseln ausführen

Setzen Sie den neuen Schlüssel (`encryptionSecret` oder das Secret, das `externalSecrets.encryptionSecret` nennt), nennen Sie den alten und führen Sie das Upgrade aus:

```yaml title="values.yaml"
encryptionSecret: <the new key, from openssl rand -hex 32>
encryptionSecretRotation:
  previousSecret:
    existingSecret:
      name: oneuptime-encryption-secret-previous
      passwordKey: encryption-secret
```

Warten Sie, bis jeder Pod das neue Release ausführt: Ein Pod, der noch nur mit dem alten Schlüssel läuft, schreibt Werte, die die Rotation erneut finden muss.

Liegt der Schlüssel in einer Datei, die Vorrang vor `encryptionSecret` hat, lassen Sie `encryptionSecret`, wie es ist: Richten Sie `encryptionSecretRotation.previousSecret.file` auf die eingebundene Datei mit dem alten Schlüssel (das setzt `ENCRYPTION_SECRET_PREVIOUS_FILE` und hält den alten Schlüssel aus Kubernetes-Secrets heraus), führen Sie das Upgrade aus, und warten Sie, bis jeder Pod das neue Release ausführt. Legen Sie dann den neuen Schlüssel in den Geheimnisspeicher der Datei, und starten Sie die Pods neu, da sie die Datei nur beim Start lesen: `kubectl rollout restart deployment -n <namespace>`. Der Rotations-Job bindet dieselben Volumes ein, die für das ganze Chart gelten, und liest beide Dateien:

```yaml title="values.yaml"
encryptionSecretRotation:
  previousSecret:
    file: /mnt/secrets/encryption-secret-previous
```

### Den Rotations-Job ausführen

Führen Sie das Upgrade noch einmal mit `encryptionSecretRotation.runJob: true` aus. Der Job `<release>-rotate-encryption-secret-<revision>` verschlüsselt jeden gespeicherten Wert mit dem neuen Schlüssel neu. Sein Log sagt, was er getan hat, und listet die API-Schlüssel und SCIM-Tokens auf, die noch nicht neu gehasht wurden:

```bash
kubectl logs job/<release>-rotate-encryption-secret-<revision> -n <namespace>
```

Schlägt er fehl, führen Sie das Upgrade noch einmal aus, um ihn erneut zu starten: Er macht dort weiter, wo er aufgehört hat.

### Den alten Schlüssel aus dem Release entfernen

Sobald das Log des Jobs oder eines späteren Laufs keinen API-Schlüssel und kein SCIM-Token mehr auflistet, das noch neu gehasht werden muss, setzen Sie `runJob` wieder auf `false`, leeren `encryptionSecretRotation.previousSecret` und führen das Upgrade aus. Solange die Rotation nicht abgeschlossen ist, starten die Pods nicht ohne den alten Schlüssel.
:::
:::

## Die anderen Geheimnisse

Keines davon verschlüsselt, was OneUptime speichert, daher lässt sich jedes allein über die Einstellung ändern, mit den jeweils genannten Folgen.

Solange `ONEUPTIME_SECRET` oder `REGISTER_PROBE_KEY` nicht gesetzt oder noch ein Wert ist, den das OneUptime-Repository mitliefert, oder ein Datenspeicher-Passwort noch einen solchen Wert enthält, meldet das die Seite **OneUptime-Zustand** des Admin-Dashboards, mit dem Namen der Einstellung und nie mit ihrem Wert.

### ONEUPTIME_SECRET

Der Cluster-Schlüssel, den die eigenen Dienste von OneUptime einander vorlegen. Setzen Sie mit Docker Compose einen neuen Wert in `config.env` und führen Sie `npm start` aus, das jeden Container damit neu erstellt. Setzen Sie auf Kubernetes `oneuptimeSecret` (oder `externalSecrets.oneuptimeSecret`) und führen Sie das Upgrade aus: Bis jeder Pod das neue Release ausführt, werden Aufrufe zwischen einem alten und einem neuen Pod abgewiesen.

### REGISTER_PROBE_KEY

Was eine Sonde vorlegt, um sich als globale Sonde zu registrieren. Bereits registrierte Sonden funktionieren weiter. Eine Sonde, die Sie außerhalb der Installation betreiben, registriert sich von da an mit dem neuen Wert: Setzen Sie ihn dort ebenfalls. Setzen Sie ihn mit Docker Compose in `config.env` und führen Sie `npm start` aus; setzen Sie auf Kubernetes `registerProbeKey` (oder `externalSecrets.registerProbeKey`) und führen Sie das Upgrade aus.

### Sonden- und Runner-Schlüssel

Die mitgelieferten globalen Sonden und der Runner legen `GLOBAL_PROBE_1_KEY`, `GLOBAL_PROBE_2_KEY` und `GLOBAL_RUNNER_KEY` vor und registrieren sich bei jedem Start erneut damit: Setzen Sie einen neuen Wert in `config.env` und führen Sie `npm start` aus, ohne Lücke in der Überwachung. Sonden und Runner, die einem Projekt hinzugefügt wurden, haben einen Schlüssel, den OneUptime erzeugt hat: Die Schaltfläche **Sonden-Schlüssel zurücksetzen** auf der Seite der Sonde oder **Runner-Schlüssel zurücksetzen** auf der Seite des Runners erzeugt einen neuen, den Sie dann der Sonde oder dem Runner geben. Das Rotieren von `ENCRYPTION_SECRET` lässt alle diese Schlüssel weiter funktionieren.

### Datenspeicher-Passwörter

`DATABASE_PASSWORD` ist das Passwort von PostgreSQL, und PostgreSQL übernimmt es nur, wenn es seine Datenbank anlegt: Ändern Sie das Passwort zuerst in PostgreSQL (`ALTER USER`), setzen Sie dann denselben Wert in `config.env` und führen Sie `npm start` aus. Das ClickHouse und das Valkey, die Docker Compose ausführt, übernehmen `CLICKHOUSE_PASSWORD` und `VALKEY_PASSWORD` bei jedem Start, daher genügen ein neuer Wert in `config.env` und `npm start`, und ClickHouse behält seine Daten. Ein Datenspeicher, den OneUptime nicht selbst ausführt, bekommt ein neues Passwort zuerst dort, wo er verwaltet wird, dann in den Einstellungen von OneUptime oder in Ihren Helm-Werten.

### VAPID-Schlüssel

`VAPID_PUBLIC_KEY` und `VAPID_PRIVATE_KEY` (die Werte `vapid` des Charts) signieren Browser-Push-Benachrichtigungen. Ein neues Paar beendet jedes Browser-Abonnement, das mit dem alten Paar besteht: Benutzer schalten die Browser-Benachrichtigungen erneut ein. Setzen Sie beide zusammen, und führen Sie dann `npm start` oder das Upgrade aus.

### Let's-Encrypt-Kontoschlüssel

`LETS_ENCRYPT_ACCOUNT_KEY` (`letsEncrypt.accountKey` des Charts oder `letsEncrypt.existingSecret`) ist das Konto, mit dem OneUptime Zertifikate für benutzerdefinierte Domains bestellt. Bleibt er leer, erzeugt OneUptime einen und speichert ihn mit `ENCRYPTION_SECRET` verschlüsselt. Ein neuer Schlüssel ist ein neues Konto: Bereits ausgestellte Zertifikate funktionieren weiter, und Erneuerungen werden mit dem neuen Konto bestellt.
