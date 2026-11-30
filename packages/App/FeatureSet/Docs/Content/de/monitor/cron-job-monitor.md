# Cron-Job-Überwachung

Ein Cron-Job-Monitor überwacht einen geplanten Job. Sie teilen OneUptime mit, wann der Job laufen soll, und der Job meldet jeden Lauf an die URLs des Monitors. OneUptime eröffnet einen Vorfall, wenn ein Lauf verpasst wird, fehlschlägt oder zu lange dauert, und löst ihn auf, sobald der nächste Lauf gut verläuft.

Er baut auf dem [Eingehende-Anfrage-Überwachung](/docs/monitor/incoming-request-monitor) auf: Er verwendet denselben geheimen Schlüssel und dieselbe `/heartbeat`-URL und ergänzt einen Zeitplan, Laufzeiten und die Erkennung von Fehlern.

## Einen Cron-Job-Monitor erstellen

Gehen Sie zu **Monitore** und klicken Sie auf **Monitor erstellen**. Wählen Sie unter **Monitortyp** den Eintrag **Cron-Job**, geben Sie einen **Name** ein und legen Sie dann den **Zeitplan** fest: einen Cron-Ausdruck mit fünf Feldern, etwa `0 2 * * *` für jeden Tag um 02:00 Uhr. Auf der Seite des Monitors sehen Sie die URLs, die aufgerufen werden sollen.

Unter **Weitere Felder** können Sie außerdem festlegen:

- **Zeitzone**: Die Zeitzone, in der der Zeitplan gelesen wird. Standard ist UTC.
- **Karenzzeit (Minuten)**: Wie lange nach der geplanten Zeit sich ein Lauf noch melden darf, bevor er als verpasst gilt.
- **Maximale Dauer (Minuten)**: Wie lange ein Lauf dauern darf, vom Start-Ping bis zum Ende. Leer lassen für keine Begrenzung.

## Die Ping-URLs

Ihr Monitor hat drei URLs, die aus seinem geheimen Schlüssel gebildet werden:

```text
https://oneuptime.com/heartbeat/YOUR_SECRET_KEY/start
https://oneuptime.com/heartbeat/YOUR_SECRET_KEY/success
https://oneuptime.com/heartbeat/YOUR_SECRET_KEY/fail
```

Ersetzen Sie `https://oneuptime.com` bei Eigenhosting durch die URL Ihrer OneUptime-Instanz. Senden Sie **GET**- oder **POST**-Anfragen.

- **start** markiert den Beginn eines Laufs. Er ist optional, aber ohne ihn kann OneUptime nicht feststellen, wie lange ein Lauf gedauert hat.
- **success** markiert einen Lauf, der gut endete. Eine einfache Anfrage an `/heartbeat/YOUR_SECRET_KEY` bedeutet dasselbe.
- **fail** markiert einen Lauf, der schlecht endete.

Hängen Sie `?exitCode=N` an eine beliebige davon an, um den Exit-Code des Jobs zu melden. Ein Exit-Code ungleich null zählt als Fehlschlag, egal welche URL aufgerufen wurde. Was Sie als Body senden, wird als Log des Laufs gespeichert und erscheint in den Logs des Monitors.

Beginnt ein neuer Lauf, während ein anderer noch läuft, gilt der letzte Start. Ein Erfolgs-Ping ohne Start-Ping zählt als Lauf mit unbekannter Dauer.

## Einen Lauf melden

Umschließen Sie Ihren Job so, dass er davor und danach meldet:

```bash
curl -fsS https://oneuptime.com/heartbeat/YOUR_SECRET_KEY/start
/usr/local/bin/backup.sh
curl -fsS "https://oneuptime.com/heartbeat/YOUR_SECRET_KEY/success?exitCode=$?"
```

So senden Sie das Ende der Ausgabe des Jobs zusammen mit dem Ergebnis:

```bash
output=$(/usr/local/bin/backup.sh 2>&1); code=$?
echo "$output" | tail -c 10000 | curl -fsS --data-binary @- \
  "https://oneuptime.com/heartbeat/YOUR_SECRET_KEY/success?exitCode=$code"
```

## Was als Fehler zählt

- **Verpasster Lauf**: Eine geplante Zeit ist um mehr als die Karenzzeit verstrichen, und vom Job kam seitdem nichts an. Zeiten vor der Erstellung des Monitors zählen nie. Solange ein Lauf noch andauert und eine maximale Dauer festgelegt ist, gilt kein Lauf als verpasst: Ein hängender Lauf wird stattdessen als zu lang gemeldet.
- **Fehlgeschlagener Lauf**: Der letzte Lauf endete mit einem Fehler-Ping oder einem Exit-Code ungleich null.
- **Zu langer Lauf**: Der laufende Lauf oder der letzte hat die maximale Dauer überschritten.

Der Monitor prüft den Zeitplan jede Minute, sodass ein verpasster oder zu langer Lauf nach etwa einer Minute auffällt.

## Kriterien

Ein neuer Cron-Job-Monitor startet mit zwei Kriterien. Der Monitor wechselt auf **Offline** und ein Vorfall wird eröffnet, sobald eine dieser Prüfungen wahr ist: **Cron-Job-Lauf verpasst**, **Cron-Job-Lauf fehlgeschlagen**, **Cron-Job-Lauf zu lang**. Er wechselt zurück auf **Online** und der Vorfall löst sich selbst auf, wenn alle drei falsch sind.

Sie können diese Kriterien wie alle anderen bearbeiten: Entfernen Sie zum Beispiel **Cron-Job-Lauf zu lang**, um langsame Läufe zu ignorieren, oder fügen Sie einen Filter **JavaScript-Ausdruck** auf das Log hinzu, das Ihr Job sendet.

> [!NOTE]
> Der geheime Schlüssel in der URL ist die Zugangsberechtigung. Wer ihn kennt, kann Läufe für den Monitor melden; behandeln Sie ihn daher als Geheimnis. Um ihn zu ersetzen, verwenden Sie **Geheimen Schlüssel für eingehende Anfragen zurücksetzen** auf der Seite **Einstellungen** des Monitors und aktualisieren Sie dann den Job.
