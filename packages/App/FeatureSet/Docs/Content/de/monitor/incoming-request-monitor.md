# Eingehende-Anfrage-Überwachung

Ein Monitor für eingehende Anfragen gibt Ihnen eine URL, an die andere Systeme HTTP-Anfragen senden. OneUptime prüft jede Anfrage gegen Ihre Kriterien und kann den Status des Monitors ändern, Vorfälle eröffnen und Ihre Bereitschaft benachrichtigen.

Er deckt zwei verschiedene Aufgaben ab:

- **Heartbeat-Überwachung** — ein Cronjob, ein Worker oder ein Gerät ruft die URL nach Zeitplan auf, und OneUptime eröffnet einen Vorfall, wenn die Aufrufe ausbleiben.
- **Warnungen aus einem anderen System empfangen** — Prometheus Alertmanager, Grafana oder alles andere, was JSON per POST senden kann, schickt Warnungen herein, und OneUptime macht aus jeder einen Vorfall mit Bereitschaftseskalation und automatischer Behebung bei Erholung.

Beide verwenden denselben Monitortyp. Was sie unterscheidet, sind die Kriterien, die Sie konfigurieren.

:::cards
- [Den Monitor erstellen](#einen-monitor-für-eingehende-anfragen-erstellen): In wenigen Schritten eine Heartbeat-URL erhalten.
- [Einen Heartbeat senden](#einen-heartbeat-senden): Aus curl, Cron, Node.js, Python oder Go.
- [Alarmieren, wenn Aufrufe ausbleiben](#als-offline-markieren-wenn-10-minuten-kein-heartbeat-kommt-ein-totmannschalter): Den Monitor zu einem Totmannschalter machen.
- [Warnungen empfangen](#warnungen-aus-einem-anderen-system-empfangen): Ein Vorfall pro Alertmanager- oder Grafana-Warnung.
- [In Slack posten, ohne zu alarmieren](#in-slack-posten-ohne-jemanden-zu-alarmieren): Einen Kanal informieren und nur außerhalb der Arbeitszeit alarmieren.
- [SNS oder Event Grid abonnieren](#amazon-sns-oder-azure-event-grid-abonnieren): Das Abonnement mit einem Klick bestätigen.
:::

## So funktioniert es

Nichts prüft Ihr System von außen: Ihr System ruft die URL des Monitors auf, OneUptime antwortet sofort und prüft die Anfrage dann gegen die Kriterien des Monitors. Ein Kriterium, das auf Anfragen prüft, die *ausgeblieben* sind, wird außerdem alle 30 Sekunden im Hintergrund erneut geprüft, sodass auch Stille einen Vorfall auslösen kann.

```mermaid title="Ein Heartbeat, von Ihrem Job bis zur Bereitschaft"
sequenceDiagram
    participant J as Ihr Job
    participant O as OneUptime
    participant T as Bereitschaftsteam
    J->>O: GET oder POST /heartbeat/KEY
    O-->>J: 200 sofort
    O->>O: Die Kriterien prüfen
    Note over O: Alle 30 Sekunden auf<br/>fehlende Anfragen prüfen
    O->>T: Vorfall, wenn ein<br/>Kriterium zutrifft
```

Verwenden Sie ihn, um:

- Cronjobs und geplante Aufgaben zu überwachen
- zu prüfen, dass Hintergrund-Worker laufen
- Dienste hinter Firewalls zu überwachen, die von außen nicht erreichbar sind
- Warnungen von Prometheus Alertmanager, Grafana und anderen Alarmsystemen zu empfangen
- Heartbeat-Signale von jedem HTTP-fähigen System zu verfolgen

## Einen Monitor für eingehende Anfragen erstellen

:::steps
### Einen neuen Monitor beginnen

Gehen Sie zu **Monitore** und klicken Sie auf **Monitor erstellen**.

### Eingehende Anfrage wählen

Wählen Sie unter **Monitortyp** die Option **Eingehende Anfrage** — sie ist einer der häufigen Typen ganz oben. Geben Sie einen **Name** ein und klicken Sie dann auf **Weiter**.

### Die Kriterien prüfen

Der Schritt **Kriterien** beginnt mit [den Standardkriterien](#was-sie-von-anfang-an-bekommen). Für einen Heartbeat klicken Sie auf **Kriterien hinzufügen** und geben dem neuen Kriterium einen Filter **Eingehende Anfrage** / **Nicht empfangen in Minuten**, der den Status auf offline ändert und einen Vorfall eröffnet, mit eingeschaltetem **Vorfall automatisch beheben**. Ziehen Sie es dann an den Anfang der Liste — warum, steht unter [Beispielkriterien](#beispielkriterien).

### Den Monitor erstellen

Klicken Sie auf **Monitor erstellen**. Der Monitor öffnet sich auf seiner Seite **Übersicht**, wo die Karte **Den ersten Heartbeat senden** die **Heartbeat-URL** mit einer Kopierschaltfläche und einen `curl`-Beispielbefehl zeigt.

### Die erste Anfrage senden

Richten Sie Ihren Dienst so ein, dass er Anfragen an diese URL sendet (siehe [Einen Heartbeat senden](#einen-heartbeat-senden)). Sobald die erste Anfrage eintrifft, macht die Karte der Historie des Monitors Platz, und eine Karte **Heartbeat-URL** zeigt die URL und wann die letzte Anfrage kam.
:::

> [!NOTE]
> Die URL enthält den geheimen Schlüssel des Monitors, deshalb können sie nur Personen sehen, die Monitore bearbeiten dürfen. Sie finden sie jederzeit wieder auf der Seite **Dokumentation** des Monitors, im Abschnitt **Konfiguration** seines Seitenmenüs.

## Die Anfrage-URL

Ihr Monitor hat eine eindeutige URL in diesem Format:

```text
https://oneuptime.com/heartbeat/YOUR_SECRET_KEY
```

Ersetzen Sie `https://oneuptime.com` durch die URL Ihrer OneUptime-Instanz, wenn Sie selbst hosten.

Senden Sie **GET**- oder **POST**-Anfragen an diese URL. HEAD wird angenommen und wie GET behandelt; PUT, PATCH und DELETE liefern 404. Der geheime Schlüssel im Pfad ist der Berechtigungsnachweis: Kein Header und kein Token ist nötig, es sei denn, das Projekt [verlangt bei jeder Anfrage ein Geheimnis](#bei-jeder-anfrage-ein-geheimnis-verlangen). Query-Strings werden ignoriert: Senden Sie, was Kriterien lesen sollen, im Body oder in den Headern.

> [!WARNING]
> Jeder, der diese URL kennt, kann den Monitor als gesund markieren, behandeln Sie sie also als Geheimnis. Wird sie bekannt, öffnen Sie die Seite **Einstellungen** des Monitors und klicken Sie auf **Geheimen Schlüssel für eingehende Anfragen zurücksetzen**, und aktualisieren Sie dann jeden Absender. Die Übersicht des Monitors zeigt die letzte Anfrage so, wie seine Protokolle sie behalten: mit maskierten Geheimnissen und personenbezogenen Daten, und ohne Header und Body, wenn **Anfrageinhalt behalten** ausgeschaltet ist. Die Maskierung erkennt nur die Namen und Muster, die sie kennt — senden Sie an diesen Endpunkt also keine API-Schlüssel oder Tokens.

> [!IMPORTANT]
> OneUptime antwortet sofort mit `200` und einem leeren JSON-Objekt (`{}`) und verarbeitet die Anfrage über eine Warteschlange. Diese Antwort wird geschrieben, bevor irgendeine Prüfung stattfindet, ein `200` ist also **keine** Bestätigung, dass die Anfrage angenommen wurde — ein falscher geheimer Schlüssel, ein gelöschter Monitor und ein deaktivierter Monitor liefern ebenfalls `200`. Prüfen Sie in der Zeitleiste des Monitors, ob Anfragen ankommen. Ein Projekt, das bei jeder Anfrage ein Geheimnis verlangt, beantwortet eine Anfrage ohne Geheimnis mit `401`, und ein Dienst, der die URL prüft, bevor er etwas zustellt, bekommt die Antwort, die er erwartet: siehe [Dienste, die die URL zuerst prüfen](#dienste-die-die-url-zuerst-prüfen).

### Einen Anfragetext senden

Wenn Sie Felder im Body ansprechen wollen — `{{requestBody.status}}` in einem Vorfalltitel, einen JSON-Pfad bei der Vorfallgruppierung oder ein Kriterium mit JavaScript-Ausdruck —, senden Sie `Content-Type: application/json`. Davon gehen diese Seiten durchgehend aus. Der Body muss ein JSON-Objekt oder -Array sein: fehlerhaftes JSON oder ein bloßer Wert wie `"error"` wird mit `500` abgelehnt.

| Content-Type | Was Kriterien und Vorlagen sehen |
| --- | --- |
| `application/json` | Das geparste JSON. |
| `application/x-www-form-urlencoded` | Das geparste Formular. Schlüssel in eckigen Klammern werden verschachtelt (`alerts[0][status]=firing`), und jeder Wert ist eine Zeichenkette. |
| `text/plain` | Das geparste JSON, wenn der Text ein JSON-Objekt oder -Array ist: So sendet Amazon SNS seine Nachrichten. Jeder andere Text ist der Text selbst, sodass `backup failed: error 42` den Monitor mit den Standardkriterien offline setzt. |
| `application/cloudevents+json` oder ein anderer `+json`-Typ | Das geparste JSON: So stellt Azure Event Grid CloudEvents zu. |
| Alles andere oder keiner | Ein leerer Body (`{}`), sodass kein Verweis auf `requestBody` aufgelöst wird, und eine Vorlage gibt ihn wörtlich aus. |

Bodys bis 50 MB werden angenommen; ein größerer wird mit `413` abgelehnt. Mit `Content-Encoding: gzip` komprimierte Bodys werden dekomprimiert (bis 50 MB) und anhand ihres Inhaltstyps gelesen, genau wie unkomprimierte Bodys.

### Einen Heartbeat senden

Jedes Beispiel sendet eine Anfrage. Ersetzen Sie `YOUR_SECRET_KEY` durch den Schlüssel aus der URL Ihres Monitors.

:::tabs
@tab curl
```bash
# Simple GET request
curl https://oneuptime.com/heartbeat/YOUR_SECRET_KEY

# POST request with a JSON body
curl -X POST https://oneuptime.com/heartbeat/YOUR_SECRET_KEY \
  -H "Content-Type: application/json" \
  -d '{"status": "healthy", "version": "1.2.3"}'
```
@tab Cron
```bash
# Send a heartbeat every 5 minutes
*/5 * * * * curl -fsS https://oneuptime.com/heartbeat/YOUR_SECRET_KEY > /dev/null

# Or ping only when the job succeeds, so a failed run counts as a missed heartbeat
0 2 * * * /usr/local/bin/backup.sh && curl -fsS https://oneuptime.com/heartbeat/YOUR_SECRET_KEY > /dev/null
```
@tab Node.js
```javascript title="heartbeat.mjs"
// Node.js 18 or later: fetch is built in. Run with `node heartbeat.mjs`.
const response = await fetch(
  "https://oneuptime.com/heartbeat/YOUR_SECRET_KEY",
  {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ status: "healthy", version: "1.2.3" }),
  },
);

console.log(response.status); // 200
```
@tab Python
```python title="heartbeat.py"
# Python 3, standard library only. Run with `python3 heartbeat.py`.
import json
import urllib.request

request = urllib.request.Request(
    "https://oneuptime.com/heartbeat/YOUR_SECRET_KEY",
    data=json.dumps({"status": "healthy", "version": "1.2.3"}).encode(),
    headers={"Content-Type": "application/json"},
    method="POST",
)

with urllib.request.urlopen(request, timeout=10) as response:
    print(response.status)  # 200
```
@tab Go
```go title="heartbeat.go"
// Run with `go run heartbeat.go`.
package main

import (
	"bytes"
	"fmt"
	"net/http"
)

func main() {
	body := []byte(`{"status": "healthy", "version": "1.2.3"}`)

	resp, err := http.Post(
		"https://oneuptime.com/heartbeat/YOUR_SECRET_KEY",
		"application/json",
		bytes.NewReader(body),
	)
	if err != nil {
		panic(err)
	}
	defer resp.Body.Close()

	fmt.Println(resp.StatusCode) // 200
}
```
@tab PowerShell
```powershell
# Windows PowerShell 5.1 or PowerShell 7
Invoke-RestMethod -Method Post `
  -Uri "https://oneuptime.com/heartbeat/YOUR_SECRET_KEY" `
  -ContentType "application/json" `
  -Body '{"status": "healthy", "version": "1.2.3"}'
```
:::

## Bei jeder Anfrage ein Geheimnis verlangen

Wer die URL eines Monitors hat, kann ihm Anfragen senden. Ein Projektinhaber oder Projektadministrator kann jeden Monitor für eingehende Anfragen im Projekt zusätzlich eines der eigenen Geheimnisse des Projekts verlangen lassen, egal wer den Monitor eingerichtet hat: Aktivieren Sie **Bei jeder Anfrage ein Geheimnis verlangen**. Eine Anfrage ohne Geheimnis wird mit `401` und dem Grund abgelehnt, bevor sie als Heartbeat zählt, als letzte Anfrage des Monitors gespeichert wird oder Kriterien erreicht. Eine Anfrage mit Geheimnis geht wie bisher an die eigenen Kriterien des Monitors.

Projektinhaber und Projektadministratoren verwalten die Geheimnisse und den Schalter, ebenso eine benutzerdefinierte Rolle mit den Berechtigungen Create, Read, Edit und Delete Incoming Request Secret: Read zeigt die Werte der Geheimnisse, und Edit schaltet zudem den Schalter ein und aus.

:::steps
### Ein Geheimnis erstellen

Gehen Sie zu **Monitore → Einstellungen → Eingehende Webhook-Geheimnisse** und erstellen Sie ein Geheimnis. Geben Sie ihm einen Namen, OneUptime generiert den Wert; kopieren Sie ihn aus der Liste.

### Es von jedem Absender senden

Senden Sie das Geheimnis im Header `X-OneUptime-Secret` oder als Bearer-Token im Header `Authorization`, je nachdem, was Ihr Absender setzen kann. Ein Absender, der keinen eigenen Header setzen kann, kann stattdessen jede Anfrage mit dem Geheimnis signieren: siehe [Anfragen mit dem Geheimnis signieren](#anfragen-mit-dem-geheimnis-signieren).

### Die vergessenen Absender finden

Sobald das Projekt ein Geheimnis hat, prüft OneUptime jede Anfrage darauf, ohne schon eine abzulehnen. **Anfragen ohne Geheimnis** auf derselben Seite listet jeden Monitor für eingehende Anfragen, der in den letzten 24 Stunden eine Anfrage ohne gültiges Geheimnis erhalten hat, und warum: Es wurde keines gesendet oder ein falsches. Stellen Sie diese Absender um. Ein Monitor, dessen Absender umgestellt sind, zeigt unter **Zuletzt mit Geheimnis** eine spätere Zeit als unter **Zuletzt ohne Geheimnis** und verschwindet innerhalb von 24 Stunden aus der Liste.

### Die Anforderung aktivieren

Aktivieren Sie **Bei jeder Anfrage ein Geheimnis verlangen**. Solange das Projekt kein Geheimnis hat, lässt sich die Anforderung nicht aktivieren, sodass kein Absender versehentlich abgelehnt wird. Bevor sie aktiviert wird, nennt OneUptime, wie viele Monitore für eingehende Anfragen in den letzten 24 Stunden eine Anfrage ohne gültiges Geheimnis erhalten haben, falls es welche gibt: Deren Absender werden ab dann abgelehnt.
:::

```bash
curl -X POST https://oneuptime.com/heartbeat/YOUR_SECRET_KEY \
  -H "X-OneUptime-Secret: YOUR_PROJECT_SECRET"

# Or as a bearer token
curl -X POST https://oneuptime.com/heartbeat/YOUR_SECRET_KEY \
  -H "Authorization: Bearer YOUR_PROJECT_SECRET"
```

OneUptime speichert das Geheimnis nie: Es entfernt den Header aus der Anfrage und maskiert ein Bearer-Token, das eines der Geheimnisse des Projekts ist, bevor es etwas speichert.

Eine Adresse, die einem Monitor in 15 Minuten mehr als 10 verschiedene falsche Geheimnisse sendet, wird danach bei jedem Geheimnis, das sie sendet, ob richtig oder falsch, mit `429` abgelehnt, bis zu der Zeit, die ihr Header `Retry-After` nennt, höchstens 15 Minuten. Absender an anderen Adressen sind nicht betroffen, und ein Absender, der immer wieder ein altes Geheimnis sendet, bekommt weiterhin die `401`, die sagt, was falsch ist.

> [!TIP]
> Um ein Geheimnis zu ersetzen, ohne jemanden abzulehnen, erstellen Sie ein zweites, stellen Ihre Absender darauf um und löschen das alte, sobald sich sein Wert unter **Zuletzt verwendet** nicht mehr ändert. Jedes Geheimnis des Projekts wird angenommen, sofern es nicht auf andere Monitore beschränkt ist, und das letzte, das einen Monitor abdeckt, lässt sich nicht löschen, solange die Anforderung aktiv ist.

### Anfragen mit dem Geheimnis signieren

Ein Absender kann jede Anfrage mit dem Geheimnis signieren, statt es zu senden, und das ist sicherer: Nichts Geheimes wird übertragen, und eine abgefangene Anfrage lässt sich später nicht erneut senden. Ziehen Sie es überall vor, wo ein Absender signieren kann. OneUptime prüft diese Signaturen, jeweils ein HMAC-SHA256 in Hex mit dem Geheimnis als Schlüssel:

| Absender | Header | Was signiert wird |
| --- | --- | --- |
| Ihr eigener Code | `X-OneUptime-Signature: t=<time>,v1=<signature>` | `<time>.<body>` |
| GitHub-Webhooks | `X-Hub-Signature-256` | Der Body |
| Slack | `X-Slack-Signature`, mit `X-Slack-Request-Timestamp` | `v0:<time>:<body>` |
| Stripe | `Stripe-Signature` | `<time>.<body>` |

`<time>` ist der Zeitpunkt, zu dem die Anfrage signiert wurde, in Sekunden seit 1970. Eine Signatur, die mehr als 5 Minuten von der Uhr von OneUptime abweicht, wird abgelehnt, ebenso eine signierte Anfrage, die ein zweites Mal gesendet wird; die Signatur von GitHub enthält keine Zeit, daher merkt sich OneUptime jede einen Tag lang. Geben Sie bei GitHub dem Webhook eines der Geheimnisse des Projekts als Secret. Slack und Stripe erzeugen ihr eigenes Signaturgeheimnis: Erstellen Sie das Geheimnis des Projekts mit diesem Wert, unter **Weitere Felder**.

```bash
body='{"status":"healthy"}'
t=$(date +%s)
sig=$(printf '%s.%s' "$t" "$body" | openssl dgst -sha256 -hmac "YOUR_PROJECT_SECRET" | sed 's/^.* //')

curl -X POST https://oneuptime.com/heartbeat/YOUR_SECRET_KEY \
  -H "Content-Type: application/json" \
  -H "X-OneUptime-Signature: t=$t,v1=$sig" \
  -d "$body"
```

Ein Geheimnis im Query-String der URL wird nicht angenommen: Proxys und Zugriffsprotokolle speichern ganze URLs, neben dem eigenen Schlüssel des Monitors. Der Eingehende-Anfrage-Ingress einer Sonde leitet den Body einer signierten Anfrage so weiter, wie er kam, sodass ihre Signatur auch dort gilt.

### Ein Geheimnis auf einige Monitore beschränken

Ein Geheimnis wird von jedem Monitor für eingehende Anfragen des Projekts angenommen, es sei denn, Sie beschränken es, wie es ein Projekt tut, dessen Mandanten jeweils ihr eigenes Geheimnis senden: Wählen Sie dafür unter **Weitere Felder** entweder **Bestimmte Monitore** oder **Monitore mit Beschriftungen**. Jeder andere Monitor lehnt es mit `401` ab, wie er ein falsches Geheimnis ablehnt, und **Anfragen ohne Geheimnis** nennt als Grund **Geheimnis nicht für diesen Monitor**. Solange die Anforderung aktiv ist, behält das Projekt mindestens ein Geheimnis, das einen Monitor abdeckt.

## Überwachungskriterien

Sie können Kriterien festlegen, die bestimmen, wann Ihr Dienst als online, beeinträchtigt oder offline gilt. Jeder Kriterienfilter hat einen **Filtertyp** (was betrachtet wird), eine **Filterbedingung** (wie verglichen wird) und einen **Wert**.

### Was Sie von Anfang an bekommen

Ein neuer Monitor für eingehende Anfragen wird mit zwei Kriterien erstellt, die den Anfragetext lesen:

| Kriterium | Filtertyp | Filterbedingung | Wert | Wirkung |
| -------- | ------------ | ---------------- | ------- | -------------------------------------------- |
| Offline  | Anfragetext | Enthält | `error` | Markiert den Monitor als offline, eröffnet einen Vorfall |
| Online   | Anfragetext | Enthält nicht | `error` | Markiert den Monitor als online |

Das passt zum häufigen Fall, dass der Absender seinen eigenen Zustand in der Nutzlast meldet: Eine Anfrage, deren Body `error` erwähnt, nimmt den Monitor offline, und die nächste Anfrage ohne das Wort bringt ihn wieder online und behebt den Vorfall. Eine Anfrage ganz ohne Body gilt als "enthält nicht `error`", ein einfacher Heartbeat-Aufruf hält den Monitor also online.

Ändern Sie den Wert auf das, was Ihr Absender tatsächlich schickt (`"status":"firing"`, `FAILED` und so weiter) — der Vergleich ist eine Teilzeichenkettensuche mit Beachtung der Groß- und Kleinschreibung über den ganzen Body, Schlüssel eingeschlossen, also trifft auch `{"error":null}` auf `error` zu.

> [!NOTE]
> Diese Standardkriterien sind **kein** Totmannschalter: Nichts davon löst aus, wenn keine Anfragen mehr kommen. Wenn Sie bei Stille alarmiert werden wollen, fügen Sie ein Kriterium **Eingehende Anfrage** / **Nicht empfangen in Minuten** hinzu, wie unten beschrieben.

### Verfügbare Filtertypen

| Filtertyp | Prüft | Hinweise |
| --------------------- | ------------------------------------------------------ | -------------------------------------------------------------------------------------------- |
| Eingehende Anfrage | Ob in einem Zeitfenster eine Anfrage einging | Die einzige Prüfung, die auslösen kann, wenn nichts ankommt |
| Anfragetext | Den Body der Anfrage | Teilzeichenkettensuche. Objekt-Bodys werden als kompaktes JSON verglichen |
| Anfrage-Header | Die Namen der Anfrage-Header | Exakter Vergleich mit einem ganzen Header-Namen, ohne Beachtung der Groß- und Kleinschreibung |
| Anfrage-Header-Wert | Die Werte der Anfrage-Header | Exakter Vergleich mit einem ganzen Header-Wert, ohne Beachtung der Groß- und Kleinschreibung |
| JavaScript-Ausdruck | Jeden Ausdruck über `requestBody` und `requestHeaders` | Die flexibelste Option — siehe [JavaScript-Ausdrücke](/docs/monitor/javascript-expression) |

### Filterbedingungen

Jeder Filtertyp bietet eigene Bedingungen:

| Filtertyp | Bedingungen |
| --- | --- |
| **Eingehende Anfrage** | **Empfangen in Minuten** — innerhalb der angegebenen Zahl von Minuten ging eine Anfrage ein. **Nicht empfangen in Minuten** — innerhalb der angegebenen Zahl von Minuten ging keine Anfrage ein. |
| **Anfragetext**, **Anfrage-Header**, **Anfrage-Header-Wert** | **Enthält** und **Enthält nicht** |
| **JavaScript-Ausdruck** | **Ergibt wahr** |

> [!NOTE]
> Header-Namen und -Werte werden kleingeschrieben verglichen, gegen den ganzen Namen oder Wert, nicht als Teilzeichenkette: `application/json` trifft nicht auf `application/json; charset=utf-8` zu. Nur **Anfragetext** sucht nach Teilzeichenketten. Header, die Ihr Proxy oder der Load Balancer von OneUptime hinzufügt (`x-forwarded-for`, `x-real-ip`), werden ebenfalls gespeichert.

Objekt-Bodys werden als kompaktes JSON ohne Leerzeichen verglichen, ein Filter **Anfragetext** / **Enthält** muss also `"status":"firing"` lauten — wer `"status": "firing"` aus einer formatierten Nutzlast kopiert, wird nie einen Treffer erhalten.

### Beispielkriterien

#### Als offline markieren, wenn 10 Minuten kein Heartbeat kommt (ein Totmannschalter)

| Feld | Wert |
| --- | --- |
| **Filtertyp** | Eingehende Anfrage |
| **Filterbedingung** | Nicht empfangen in Minuten |
| **Wert** | `10` |

#### Anhand des Anfragetexts als beeinträchtigt markieren

| Feld | Wert |
| --- | --- |
| **Filtertyp** | Anfragetext |
| **Filterbedingung** | Enthält |
| **Wert** | `"status":"degraded"` |

> [!IMPORTANT]
> Setzen Sie den Totmannschalter **über** die Standardkriterien. Kriterien werden von oben geprüft, und das erste, das zutrifft, entscheidet. Die Prüfung im Hintergrund liest die letzte Anfrage erneut, das Online-Standardkriterium — "Anfragetext Enthält nicht `error`" — trifft also weiter darauf zu, und ein Kriterium darunter kommt nie an die Reihe. **Kriterien hinzufügen** fügt ein Kriterium unten an: Ziehen Sie es nach oben.

> [!WARNING]
> Ein Monitor wird nur dann im Hintergrund erneut geprüft, wenn mindestens eines seiner Kriterien **Eingehende Anfrage** prüft. Ein Monitor, dessen Kriterien nur Anfragetext, Anfrage-Header oder einen JavaScript-Ausdruck prüfen, wird geprüft, wenn eine Anfrage eintrifft, und zu keinem anderen Zeitpunkt — er kann also nie von selbst offline gehen. Wenn Sie einen Alarm bei fehlendem Heartbeat wollen, brauchen Sie ein Kriterium **Eingehende Anfrage**.

Die Prüfung im Hintergrund zählt ganze Minuten und löst aus, sobald *mehr* als der Wert vergangen ist: "Nicht empfangen in Minuten: 10" löst etwa 11 Minuten nach der letzten Anfrage aus (die Prüfung läuft alle 30 Sekunden). Ein Monitor, der noch nie eine Anfrage erhalten hat, wird so behandelt, als wäre seine Erstellungszeit die letzte Anfrage, dasselbe Kriterium löst bei einem brandneuen Monitor also etwa 11 Minuten nach dem Erstellen aus, auch wenn der Absender nie eingerichtet wurde. Es zählen nur Minuten, in denen OneUptime empfangen hat: Minuten, in denen OneUptime selbst neu startet, aktualisiert wird oder aufholt, zählen nicht, wie [Wenn OneUptime keine Daten empfängt](/docs/monitor/when-oneuptime-is-not-receiving) erklärt.

## Warnungen aus einem anderen System empfangen

Alertmanager, Grafana und ähnliche Werkzeuge senden per POST ein JSON-Dokument, das eine oder mehrere Warnungen beschreibt. Standardmäßig eröffnet ein Kriterium **einen** Vorfall, eine Nutzlast mit fünf Warnungen ergäbe also einen einzigen Vorfall. Die Vorfallgruppierung ändert das: Sie liest einen Wert aus der Nutzlast und eröffnet einen **eigenen Vorfall pro unterschiedlichem Wert**, die alle gleichzeitig offen sein können.

```mermaid title="Vorfallgruppierung: ein Vorfall pro Warnung in der Nutzlast"
flowchart TB
    payload["Webhook-Nutzlast"] --> keys["Ein Schlüssel pro Warnung"]
    keys --> state{"Warnung behoben?"}
    state -->|Nein| open["Ihren Vorfall eröffnen oder offen halten"]
    state -->|Ja| resolve["Ihren Vorfall beheben"]
```

### Die Vorfallgruppierung einschalten

:::steps
1. Öffnen Sie das Kriterium und klappen Sie **Einstellungen** auf.
2. Schalten Sie **Vorfälle und Warnungen nach einem Payload-Feld gruppieren** ein.
3. Füllen Sie **Einen eigenen Vorfall eröffnen pro…** aus. Damit sich jeder Vorfall selbst behebt, füllen Sie auch Feld und Wert unter **Jeden Vorfall automatisch beheben, wenn…** aus (siehe unten). Speichern Sie dann den Monitor.
:::

| Feld | Beispiel | Was es bewirkt |
| ---------------------------------- | ---------------------------------------- | ---------------------------------------------------------------------- |
| Einen eigenen Vorfall eröffnen pro… | `requestBody.alerts[*].labels.alertname` | Der Pfad, dessen unterschiedliche Werte Vorfälle trennen |
| Feld, das die Erholung signalisiert | `requestBody.alerts[*].status` | Der Pfad, der geprüft wird, um zu entscheiden, dass sich eine Warnung erholt hat |
| Wert, der „wiederhergestellt“ bedeutet | `resolved` | Der genaue Wert, der die Erholung kennzeichnet |
| Max. Vorfälle pro Anfrage | `100` (Standard) | Sicherheitsgrenze, damit ein Feld mit vielen Werten keine unbegrenzte Zahl von Vorfällen eröffnet |

**Max. Vorfälle pro Anfrage** begrenzt, wie viele Werte einer Anfrage gelesen werden. Brauchen mehr als 50 davon auf einmal einen neuen Vorfall, erhalten die ersten 50 ihren eigenen, und für den Rest wird ein weiterer Vorfall eröffnet: Sein Titel nennt, für wie viele Werte er steht, seine Beschreibung zählt sie auf, und er wird behoben, sobald der letzte von ihnen behoben ist. Für Warnungen gilt dasselbe.

Die Gruppierung gehört zu dem Kriterium, in dem sie eingeschaltet ist. Die anderen Kriterien des Monitors gruppieren nicht: Trifft eines von ihnen auf eine Anfrage zu, eröffnet es seinen Vorfall und seine Warnung wie auf einem Monitor, bei dem kein Kriterium gruppiert.

### Pfadsyntax

Pfade müssen mit dem wörtlichen Präfix `requestBody.` beginnen. Ein Pfad ohne es — `alerts[*].labels.alertname` — findet in keiner Anfrage einen Wert. Die Hülle `{{ }}` ist optional: `requestBody.status` und `{{requestBody.status}}` verhalten sich gleich.

- `[*]` fächert über ein Array auf — ein Vorfall pro **unterschiedlichem** Wert. Elemente mit demselben Wert teilen sich einen Vorfall: Er wird eröffnet und bleibt offen, solange **eines** von ihnen noch auslöst, und wird erst behoben, wenn sich **alle** in der Nutzlast erholt haben. **Nur das erste `[*]` eines Pfads ist ein Platzhalter**; `requestBody.groups[*].alerts[*].name` trifft auf nichts zu.
- `[0]` und `[last]` wählen ein einzelnes Element und dürfen auf ein `[*]` folgen.
- Objekt- und Array-Werte, leere Zeichenketten und Nullwerte werden übersprungen. `0` und `false` sind gültige Schlüssel.
- Der Body muss ein JSON-Objekt sein; eine Nutzlast, deren oberste Ebene ein Array ist, wird nicht gruppiert.

### Anfragen ohne das Feld

Eine Anfrage, die auf ein gruppiertes Kriterium zutrifft, an dessen Pfad aber keinen Wert hat — das Feld fehlt oder ist leer, enthält ein Objekt oder eine Liste, oder der Body ist kein JSON-Objekt —, eröffnet trotzdem den Vorfall und die Warnung dieses Kriteriums: einen für den ganzen Monitor, wie das Kriterium es ohne Gruppierung täte. Ebenso ein gruppiertes Kriterium, das zutrifft, weil keine Anfragen mehr ankommen. Ein Titel, der die Gruppierungsvariable nennt, etwa `{{alertname}}`, zeigt sie wörtlich, da es keinen Wert zum Einsetzen gibt.

Dieser Vorfall wird behoben, wenn **Vorfall automatisch beheben** eingeschaltet ist und eine spätere Anfrage ohne das Feld meldet, dass sie sich erholt hat, oder eine spätere Anfrage auf ein anderes Kriterium zutrifft. Eine solche Erholung eröffnet nichts Neues.

Haben manche Elemente eines Arrays einen Wert und andere nicht, eröffnet jeder Wert seinen eigenen Vorfall, und die Elemente ohne Wert eröffnen selbst nichts.

Die Karte **Monitor-Zusammenfassung** in der **Übersicht** des Monitors zeigt, was jede Anfrage bewirkt hat, auch wenn ein Kriterium sie für den ganzen Monitor behandelt oder nichts Neues eröffnet hat.

### Die Behebung ist ereignisgesteuert

Ein Webhook beschreibt nur, was in dieser Nutzlast steht, deshalb behebt OneUptime einen Vorfall nie, weil sein Schlüssel nicht mehr auftaucht. Ein Vorfall wird nur behoben, wenn eine Nutzlast ausdrücklich sagt, dass sich dieser Schlüssel erholt hat. Zwei Dinge müssen beide zutreffen:

1. **Feld, das die Erholung signalisiert** und **Wert, der „wiederhergestellt“ bedeutet** sind gesetzt und passen zur Nutzlast. Der Vergleich ist exakt und beachtet Groß- und Kleinschreibung — `Resolved` passt nicht auf `resolved`.
2. Beim Vorfall des Kriteriums ist **Vorfall automatisch beheben** eingeschaltet, unter **Weitere Felder** im Vorfallformular. Ohne das werden passende Erholungsereignisse ignoriert und die Vorfälle bleiben offen. (Dasselbe gilt für Warnungen und **Warnung automatisch beheben**.) Beim Offline-Standardkriterium ist es von Anfang an eingeschaltet; bei einem Vorfall, den Sie einem Kriterium selbst hinzufügen, ist es zunächst ausgeschaltet.

Auch eine Warnung, die Sie einem Kriterium selbst hinzufügen, beginnt mit ausgeschaltetem **Warnung automatisch beheben**, sodass eine Erholung die Warnung offen lässt, bis es eingeschaltet ist. **Jeden Vorfall automatisch beheben, wenn…** zeigt, welche Vorfälle und Warnungen des Kriteriums eine Erholung behebt, und nennt alles, was sie offen lassen würde, mit einer Schaltfläche, die den zugehörigen Schalter einschaltet. Die Karte **Monitor-Zusammenfassung** in der **Übersicht** des Monitors nennt jeden Vorfall und jede Warnung, die eine Erholung offen gelassen hat, und warum.

Eine Erholung behebt nur die Vorfälle und Warnungen des Kriteriums, das sie liest: des Kriteriums, dessen **Feld, das die Erholung signalisiert** und **Wert, der „wiederhergestellt“ bedeutet** zur Nutzlast passen. Die Vorfälle und Warnungen eines anderen Kriteriums für denselben Wert bleiben offen, und die eines Kriteriums, das diese Felder leer lässt, werden von Hand behoben.

**Max. Vorfälle pro Anfrage** begrenzt, wie viele Werte einer Nutzlast einen Vorfall eröffnen können: die ersten, die auslösen, in der Reihenfolge der Nutzlast. Ein Wert zählt einmal, egal wie viele Elemente ihn haben. Werte, die sich erholt haben, zählen nicht, und ihre Vorfälle werden behoben, wo auch immer sie in der Nutzlast stehen. Lösen mehr Werte aus, wird für die übrigen nichts Neues eröffnet, und die Karte **Monitor-Zusammenfassung** sagt, wie viele es sind.

> [!NOTE]
> Ein Monitor, bei dem ein Kriterium nach einem Feld der Anfrage gruppiert, prüft jede Anfrage, die er erhält, einzeln und in der Reihenfolge ihres Eingangs, sodass ein Schwall von Warnungen und Erholungen den Vorfall und die Warnung jedes Werts eröffnet und behebt. Bis zu 1.000 Anfragen oder 16 MB davon warten auf ihre Prüfung; darüber hinaus werden die ältesten wartenden übersprungen, und die Karte **Monitor-Zusammenfassung** nennt, wie viele. Sie nennt auch die Grenze, die erreicht wurde, und eine selbst gehostete Installation kann beide ändern: siehe [Hinweise zum Selbsthosting](#hinweise-zum-selbsthosting). Ein Monitor ohne Gruppierung prüft nur die neueste der Anfragen, die auf ihn warten.

> [!NOTE]
> Enthält **Feld, das die Erholung signalisiert** ein `[*]`, **Einen eigenen Vorfall eröffnen pro…** aber nicht, hat sich eine Anfrage erst erholt, wenn jedes Element dieses Arrays das sagt. Mit `requestBody.alerts[*].status` und `resolved` wird ein nach `requestBody.groupLabels.alertname` gruppierter Vorfall behoben, sobald jede Warnung einer Anfrage behoben ist, und er bleibt offen, solange eine noch auslöst.

> [!WARNING]
> Ein Erholungspfad ohne `[*]` wird gegen die ganze Nutzlast geprüft, ein `status: resolved` auf Ebene der Nutzlast behebt also jeden Schlüssel dieser Nutzlast — auch Warnungen, deren eigener Status noch auslösend ist.

### Die Vorfälle benennen

Der Gruppierungsschlüssel steht Vorfall- und Warnungsvorlagen als Variable zur Verfügung, benannt nach dem **letzten Segment des Pfads**:

| Pfad | Variable |
| ---------------------------------------- | ----------------- |
| `requestBody.alerts[*].labels.alertname` | `{{alertname}}`   |
| `requestBody.alerts[*].fingerprint`      | `{{fingerprint}}` |
| `requestBody.commonLabels.severity`      | `{{severity}}`    |

Die ganze Nutzlast steht daneben zur Verfügung, ein Vorfalltitel `{{alertname}}` und eine Beschreibung mit Verweis auf `{{requestBody.commonAnnotations.summary}}` funktionieren also beide. Siehe [Vorfall- & Warnmeldungsvorlagen](/docs/monitor/incident-alert-templating).

> [!WARNING]
> Der Variablenname gehört zu der Identität, mit der OneUptime ein Erholungsereignis einem offenen Vorfall zuordnet. Ändern Sie den Gruppierungspfad in einen mit anderem letztem Segment, verwaisen alle Vorfälle, die unter dem alten Pfad gerade offen sind — sie lassen sich nicht mehr automatisch beheben und müssen von Hand geschlossen werden.

`[*]` funktioniert **nur** in den beiden Gruppierungspfad-Feldern. Anderswo wird es nicht aufgelöst, und ein nicht aufgelöster Platzhalter wird **wörtlich** ausgegeben statt geleert — ein Titel `{{requestBody.alerts[*].labels.alertname}}` erscheint mit den Klammern. Ein Titel `{{requestBody.alerts[0].annotations.summary}}` wird aufgelöst, liest aber immer die erste Warnung der Nutzlast, nicht die, für die dieser Vorfall eröffnet wurde. Bevorzugen Sie die Gruppierungsvariable plus die gemeinsamen `commonAnnotations`-Felder der Nutzlast.

### Ausgearbeitetes Beispiel

Eine vollständige Alertmanager-Konfiguration finden Sie unter [Prometheus Alertmanager](/docs/integrations/prometheus-alertmanager). Für Grafana siehe [Grafana](/docs/integrations/grafana).

### Während Vorfällen geprüft halten

Ein Vorfall, den jemand für diesen Monitor meldet – etwa aus einer seiner Warnungen mit **Vorfall melden** –, pausiert seine Prüfungen, bis der Vorfall behoben ist, daher werden die Anfragen, die in der Zwischenzeit eintreffen, nicht ausgewertet: Sie eröffnen und beheben keine Warnungen. Jede wird trotzdem in **Überwachungsprotokolle** aufgeführt, so wie sie ankam, mit dem Grund, warum sie nicht ausgewertet wurde.

Für einen Monitor, an den andere Systeme ihre Warnungen senden, sollte ein Vorfall zu einer Warnung ihn nicht davon abhalten, die nächste zu lesen. Öffnen Sie die **Einstellungen** des Monitors und schalten Sie auf der Karte **Während Vorfällen** den Schalter **Während Vorfällen weiter überwachen** ein: Für ihn gemeldete Vorfälle lassen ihn dann geprüft, auch bereits offene. Um ihn nur für einen Vorfall geprüft zu halten, entfernen Sie beim Melden den Haken bei **Überwachung pausieren**. Siehe [Überwachung, während ein Vorfall offen ist](/docs/incidents/declaring-incidents#überwachung-während-ein-vorfall-offen-ist).

## In Slack posten, ohne jemanden zu alarmieren

Eine Staging-Umgebung oder ein Produkt, dessen Probleme warten können, soll eine Anfrage vielleicht in einem Chat-Kanal posten, ohne jemanden zu alarmieren. Das leistet eine Warnung, die keine Bereitschaftsrichtlinie nennt: Sie wird über die Arbeitsbereich-Regeln des Projekts in Slack, Microsoft Teams, Mattermost oder Matrix gepostet und startet keine Eskalation.

:::steps
1. Öffnen Sie das Kriterium und schalten Sie unter **Aktionen** die Option **Wenn Filter übereinstimmen, eine Warnung erstellen.** ein. Lassen Sie ihre **Bereitschaftsrichtlinien** leer.
2. Schreiben Sie in die Warnung, was die Anfrage sagt, etwa `{{requestBody.commonAnnotations.summary}}` in ihre Beschreibung. Siehe [Vorfall- & Warnmeldungsvorlagen](/docs/monitor/incident-alert-templating).
3. Fügen Sie unter **Warnungen → Arbeitsbereich → Slack** eine Regel für die Warnungen dieses Monitors hinzu und schalten Sie **In vorhandenen Kanälen posten** ein. Slack muss zuvor [mit dem Projekt verbunden](/docs/workspace-connections/slack) sein.
:::

Eine Warnung, die keine Bereitschaftsrichtlinie nennt, kann trotzdem über die Regeln des Projekts alarmieren. Prüfen Sie, dass keine Regel unter **Warnungen → Regeln → Bereitschaftsregeln** für diese Warnungen alarmiert und keine Regel unter **Warnungen → Regeln → Vorfallsregeln** aus ihnen einen Vorfall eröffnet.

Um zu posten, ohne eine Warnung zu erstellen, schalten Sie nur **Wenn Filter übereinstimmen, Monitorstatus ändern.** ein und fügen die Regel stattdessen unter **Monitore → Arbeitsbereich → Slack** hinzu. Der Kanal erfährt dann nur, dass sich der Status des Monitors geändert hat, ohne etwas aus der Anfrage, und nur wenn er sich ändert: Weitere Anfragen, während der Monitor schon in diesem Status ist, posten nichts.

### Nur außerhalb der Arbeitszeit alarmieren

Zwei Kriterien mit denselben Filtern teilen sich die Woche, in dieser Reihenfolge:

1. Das erste postet während der Arbeitszeit. Schalten Sie in seinen **Einstellungen** die Option **Diese Kriterien nur an bestimmten Tagen und zu bestimmten Zeiten auswerten** ein und wählen Sie die Tage, die Uhrzeiten und die **Zeitzone**. Seine Warnung nennt keine Bereitschaftsrichtlinie.
2. Das zweite alarmiert in der übrigen Zeit. Es hat keine Zeiten, und seine Warnung nennt Ihre Bereitschaftsrichtlinie.

Das erste Kriterium, das auf eine Anfrage passt, entscheidet, was geschieht. Außerhalb seiner Zeiten wird das erste Kriterium übersprungen, also greift nachts und am Wochenende das zweite, und nur dann wird jemand alarmiert. Siehe [Nur an bestimmten Tagen und zu bestimmten Zeiten](/docs/monitor/criteria-and-statuses#nur-an-bestimmten-tagen-und-zu-bestimmten-zeiten).

- Eine Anfrage wird bewertet, wenn sie ankommt, nach den Zeiten, die dann gelten. Ein Problem, das um 16:55 beginnt, alarmiert nach 17:00 nur, wenn der Absender es erneut sendet, wie Alertmanager es einmal pro `repeat_interval` tut.
- Eine Warnung mit eingeschaltetem **Warnung automatisch beheben** wird behoben, wenn eine Anfrage auf ein anderes Kriterium passt. Die erste Anfrage nach Beginn der Arbeitszeit passt auf das erste Kriterium, behebt also die Warnung der Nacht und öffnet eine, die niemanden alarmiert. Lassen Sie **Warnung automatisch beheben** bei der Warnung des zweiten Kriteriums aus, damit sie offen bleibt, bis jemand sie behebt.

## Dienste, die die URL zuerst prüfen

Manche Dienste prüfen einen neuen Endpunkt, bevor sie ihm etwas zustellen: Sie senden ihm eine Anfrage und stellen erst zu, wenn er so antwortet, wie sie es erwarten. OneUptime beantwortet diese Prüfungen selbst, Sie fügen also nur die **Heartbeat-URL** des Monitors in den Dienst ein.

| Dienst | Die Prüfung | Was OneUptime antwortet |
| --- | --- | --- |
| Azure Event Grid, Event-Grid-Schema | Ein `SubscriptionValidationEvent` | Sein `validationCode`, als `validationResponse` |
| Azure Event Grid, CloudEvents-Schema | Eine `OPTIONS`-Anfrage, die ihren Ursprung nennt | `WebHook-Allowed-Origin`, mit diesem Ursprung |
| Slack Events API | Eine `url_verification`-Anfrage | Ihre `challenge` |
| Änderungsbenachrichtigungen von Microsoft Graph | Ein `POST` mit einem `validationToken` | Das Token, als `text/plain` |
| Event-Hooks von Okta | Ein `GET` mit `X-Okta-Verification-Challenge` | Die Challenge, als `verification` |

Eine Prüfung wird nur an der eigenen URL eines Monitors beantwortet, und nur wenn die Anfrage zählt: In einem Projekt, das bei jeder Anfrage ein Geheimnis verlangt, wird eine Prüfung ohne Geheimnis mit `401` abgelehnt, wie jede Anfrage, der Dienst muss das Geheimnis also in einem Header senden. Die Antwort enthält, was der Dienst zum Zurückschicken gesendet hat, und sonst nichts aus der Anfrage, und das nur, wenn es die Form hat, die der Dienst ihm gibt.

Eine Prüfung erreicht den Monitor wie jede Anfrage: Seine Kriterien werten sie aus, und sie erscheint in der **Übersicht** des Monitors; die CloudEvents-Prüfung wird beantwortet und sonst nichts. Der Eingehende-Anfrage-Ingress einer Sonde beantwortet eine Prüfung wie jede Anfrage, mit `{}`, senden Sie diese Dienste also an die eigene URL von OneUptime.

## Amazon SNS oder Azure Event Grid abonnieren

Amazon SNS sendet an einen neuen Endpunkt nichts, bis jemand das Abonnement bestätigt, indem er einen Link öffnet, den SNS dorthin sendet. Azure Event Grid sendet einen solchen Link ebenfalls, an einen Endpunkt, der seine Prüfung nicht beantwortet, und OneUptime beantwortet sie. Trifft ein Link ein, der noch zu öffnen ist, zeigt die Karte **Monitor-Zusammenfassung** in der **Übersicht** des Monitors, worauf der Dienst wartet, das Thema und eine Schaltfläche, die den Link in einem neuen Tab öffnet.

| Dienst | Die Anfrage | Schaltfläche | Gültigkeit des Links |
| --- | --- | --- | --- |
| Amazon SNS | `SubscriptionConfirmation`, für ein neues HTTPS-Abonnement | **Abonnement bestätigen** | Zwei Tage |
| Amazon SNS | `UnsubscribeConfirmation`, wenn das Abonnement gelöscht wird | **Abonnement wiederherstellen** | Zwei Tage |
| Azure Event Grid | `SubscriptionValidationEvent`, für ein neues Ereignisabonnement mit Webhook | **Abonnement validieren** | 10 Minuten |

Die Schaltfläche bleibt, bis die nächste Anfrage des Monitors eintrifft, auch nachdem Sie den Link geöffnet haben. Ist die Zeit des Links abgelaufen, sagt die Karte stattdessen, wie Sie einen neuen bekommen. Sind seitdem neuere Anfragen eingetroffen, öffnen Sie **Überwachungsprotokolle** und klicken Sie in der Zeile der Anfrage auf **Zusammenfassung anzeigen**.

Der Link und das Token darin bleiben unmaskiert, wo immer die Anfrage gespeichert wird: in ihren Details, ihren Protokollen und den Vorfällen und Warnungen, die sie eröffnet. Der Link kann nichts anderes, als Zustellungen an diesen Monitor zu starten. Nur ein Link auf die eigene Adresse des Dienstes zählt: Jeder andere wird wie üblich maskiert und bekommt keine Schaltfläche.

### Amazon SNS

:::steps
1. Öffnen Sie in der Konsole von Amazon SNS das Thema und wählen Sie **Create subscription**. Wählen Sie `HTTPS` als Protokoll und fügen Sie die **Heartbeat-URL** des Monitors als Endpunkt ein.
2. Öffnen Sie die **Übersicht** des Monitors und klicken Sie in der Karte **Monitor-Zusammenfassung** auf **Abonnement bestätigen**. In der SNS-Konsole steht das Abonnement dann nicht mehr auf **Pending confirmation**, sondern ist bestätigt.
:::

SNS sendet seine Nachrichten als JSON mit der Kennzeichnung `text/plain`, und der Monitor liest sie als JSON, sodass Kriterien, Vorlagen und die Vorfallgruppierung ihre Felder nutzen können, etwa `{{requestBody.Subject}}` und `{{requestBody.Message}}`. Das eigene JSON einer Benachrichtigung, etwa das eines CloudWatch-Alarms, kommt als Text in `Message` an.

Sagt die Karte, dass sich der Link nicht mehr öffnen lässt, markieren Sie das Abonnement in der SNS-Konsole und wählen Sie **Request confirmation**. SNS löscht ein Abonnement, das nicht innerhalb von 48 Stunden bestätigt wird; legen Sie das Abonnement in diesem Fall erneut an.

### Azure Event Grid

:::steps
1. Öffnen Sie im Azure-Portal die Ressource, deren Ereignisse Sie erhalten wollen, und fügen Sie ein Ereignisabonnement hinzu. Wählen Sie **Event Grid Schema** oder **Cloud Event Schema v1.0** als Ereignisschema, **Web Hook** als Endpunkttyp und die **Heartbeat-URL** des Monitors als Endpunkt.
2. Erstellen Sie das Ereignisabonnement. OneUptime beantwortet die Prüfung von Event Grid, das Abonnement wird also beim Erstellen validiert, und seine Ereignisse beginnen einzutreffen.
:::

Event Grid validiert einen Endpunkt, der ihm einen Code zurückschickt oder dessen Besitzer den Link öffnet, den Event Grid sendet. OneUptime schickt den Code zurück, die Karte **Monitor-Zusammenfassung** bietet **Abonnement validieren** also nur für eine Validierung an, die OneUptime nicht beantwortet hat: Öffnen Sie sie innerhalb von 10 Minuten. Der Link zeigt auf Event Grid an Port 553, den eine Firewall vor Ihrem Browser zulassen muss. Vergehen vorher 10 Minuten, schlägt das Ereignisabonnement fehl: Legen Sie es neu an.

## Bewährte Vorgehensweisen

1. **Das Zeitfenster passend setzen** — Läuft Ihr Cronjob alle 5 Minuten, setzen Sie die Schwelle "Nicht empfangen in Minuten" auf 10–15 Minuten, um gelegentliche Verzögerungen aufzufangen, und setzen Sie dieses Kriterium an den Anfang.
2. **Aussagekräftige Daten senden** — Senden Sie Statusinformationen im Anfragetext, damit Sie feingranulare Kriterien einrichten können.
3. **POST mit `Content-Type: application/json` verwenden** — alles, was im Body liest, hängt davon ab.
4. **Die beiden Aufgaben nicht auf einem Monitor mischen** — ein Monitor, der ereignisgesteuerte Warnungen empfängt, hat keinen regelmäßigen Takt, ein Kriterium "Nicht empfangen in Minuten" darauf würde also flattern. Verwenden Sie für den Totmannschalter einen eigenen Monitor.
5. **Den Monitor überwachen** — Sorgen Sie dafür, dass der Dienst, der die Anfragen sendet, eine ordentliche Fehlerbehandlung hat, damit fehlgeschlagene Anfragen nicht unbemerkt bleiben.
6. **Einen Ereignisempfänger während Vorfällen geprüft halten** — Schalten Sie bei einem Monitor, der Warnungen von einem anderen System empfängt, **Während Vorfällen weiter überwachen** in seinen **Einstellungen** ein, damit ein für ihn gemeldeter Vorfall ihn nicht pausiert. Siehe [Während Vorfällen geprüft halten](#während-vorfällen-geprüft-halten).

## Fehlerbehebung

:::details Mein Absender bekommt 200, aber am Monitor erscheint nichts
Die `200` wird gesendet, bevor die Anfrage geprüft wird, sie beweist also nicht, dass die Anfrage angenommen wurde. Prüfen Sie, ob der geheime Schlüssel in der URL zur **Heartbeat-URL** des Monitors passt und ob der Monitor nicht deaktiviert ist. Sehen Sie dann in der Zeitleiste des Monitors nach, ob Anfragen ankommen.
:::

:::details Anfragen kommen an, aber der Monitor eröffnet keine Warnungen, während ein Vorfall offen ist
Ein von Hand für den Monitor gemeldeter Vorfall pausiert seine Prüfungen, daher werden seine Anfragen in **Überwachungsprotokolle** als **Nicht ausgewertet: Die Überwachung ist durch einen Vorfall pausiert** aufgeführt, und das Banner auf seinen Seiten sagt es. Schalten Sie **Während Vorfällen weiter überwachen** in seinen **Einstellungen** ein: Seine Prüfungen starten sofort wieder, und die nächsten Anfragen werden ausgewertet. Die Anfragen, die aufgeführt wurden, während er pausiert war, werden nachträglich nicht ausgewertet. Siehe [Während Vorfällen geprüft halten](#während-vorfällen-geprüft-halten).
:::

:::details Mein Absender bekommt 401
Das Projekt verlangt bei jeder Anfrage ein Geheimnis, und die Anfrage hat keines gesendet oder eines, das nicht zum Projekt gehört: Die Antwort sagt, was davon zutrifft. Senden Sie eines der Geheimnisse des Projekts im Header `X-OneUptime-Secret` oder als Bearer-Token, wie [Bei jeder Anfrage ein Geheimnis verlangen](#bei-jeder-anfrage-ein-geheimnis-verlangen) zeigt. Eine abgelehnte Anfrage erreicht den Monitor nie. Eine `401` bekommt sie auch mit einem Geheimnis des Projekts, das auf andere Monitore beschränkt ist, und für eine signierte Anfrage, deren Signatur älter als 5 Minuten ist, schon einmal gesendet wurde oder mit einem anderen Geheimnis oder über einen unterwegs veränderten Body erstellt wurde.
:::

:::details Mein Absender bekommt eine 429
Seine Adresse hat einem Monitor in 15 Minuten mehr als 10 verschiedene falsche Geheimnisse oder Signaturen gesendet, daher wird jede Anfrage mit einem Geheimnis, die sie diesem Monitor sendet, bis zu der Zeit in ihrem Header `Retry-After` abgelehnt. Ein Absender, der mit einem falschen Geheimnis signiert, erzeugt jedes Mal eine neue falsche Signatur und landet schnell hier: Geben Sie ihm ein Geheimnis, das der Monitor annimmt, wie [Bei jeder Anfrage ein Geheimnis verlangen](#bei-jeder-anfrage-ein-geheimnis-verlangen) zeigt, und seine Anfragen werden angenommen, sobald die Zeit abgelaufen ist.
:::

:::details Der Monitor bekommt keine Anfragen mehr, seit ein Geheimnis verlangt wird
Seine Absender senden kein Geheimnis oder ein falsches, daher wird jede ihrer Anfragen abgelehnt. Eine Zeile unter der **Heartbeat-URL** des Monitors sagt, wann die letzte abgelehnte Anfrage kam, und **Anfragen ohne Geheimnis** listet jeden Monitor, der in den letzten 24 Stunden eine bekommen hat, und warum. Senden Sie von diesen Absendern eines der Geheimnisse des Projekts, wie [Bei jeder Anfrage ein Geheimnis verlangen](#bei-jeder-anfrage-ein-geheimnis-verlangen) zeigt.
:::

:::details Der Monitor geht nie offline, wenn die Heartbeats ausbleiben
Nur ein Kriterium **Eingehende Anfrage** (**Nicht empfangen in Minuten**) bemerkt Stille. Fügen Sie eines hinzu, falls keines da ist, und ziehen Sie es über die Standardkriterien: Das Online-Standardkriterium trifft bei jeder Prüfung im Hintergrund auf die letzte Anfrage zu, und das erste Kriterium, das zutrifft, entscheidet.
:::

:::details Ein Filter Anfragetext trifft nie zu
Senden Sie `Content-Type: application/json` und schreiben Sie den Wert als kompaktes JSON — `"status":"firing"`, ohne Leerzeichen nach dem Doppelpunkt. Ohne JSON-, Formular- oder `text/plain`-Content-Type ist der Body leer, und ein Filter darauf trifft nie zu.
:::

:::details Ein Dienst meldet, dass die URL seine Prüfung nicht beantwortet hat
Geben Sie dem Dienst die **Heartbeat-URL** des Monitors, bei OneUptime selbst statt bei einer Sonde. Verlangt das Projekt bei jeder Anfrage ein Geheimnis, wird die Prüfung mit `401` abgelehnt, sofern der Dienst das Geheimnis nicht sendet. Lassen Sie den Dienst die URL dann erneut prüfen: Sie wird sofort beantwortet.
:::

:::details Ein Filter Anfrage-Header trifft nie zu
Header-Namen und -Werte werden als Ganzes verglichen. Geben Sie den vollständigen Wert an, etwa `application/json; charset=utf-8`, statt eines Teils davon.
:::

:::details Amazon SNS meldet, dass das Abonnement auf Bestätigung wartet
Klicken Sie in der Karte **Monitor-Zusammenfassung** in der **Übersicht** des Monitors auf **Abonnement bestätigen**. Sind seitdem neuere Anfragen eingetroffen, öffnen Sie **Überwachungsprotokolle** und klicken Sie in der Zeile der Bestätigung auf **Zusammenfassung anzeigen**. Ist **Anfrageinhalt behalten** ausgeschaltet, behält der Monitor keinen Body und damit auch keinen Link: Schalten Sie es in den **Einstellungen** des Monitors ein, dann wird die letzte Anfrage wieder mit ihrem Link angezeigt.
:::

:::details Der Absender bekommt 500
Die Anfrage sagt `Content-Type: application/json`, ihr Body ist aber kein JSON-Objekt oder -Array. Senden Sie gültiges JSON oder einen anderen Content-Type.
:::

## Hinweise zum Selbsthosting

Ein Monitor, der nach einem Feld der Anfrage gruppiert, hält jede Anfrage in Valkey, bis sie an der Reihe ist, oder in PostgreSQL auf einem Server ohne Valkey. Auf einer selbst gehosteten Installation begrenzen das drei Einstellungen. Mit Docker Compose setzen Sie sie in `config.env`, mit Helm unter `incomingRequests` in den Werten des Charts, die den App- und den Worker-Pods dieselben geben:

| Einstellung | Helm-Wert | Standard | Bereich | Was sie begrenzt |
| --- | --- | --- | --- | --- |
| `INCOMING_REQUEST_MAX_PENDING_REQUESTS_PER_MONITOR` | `incomingRequests.maxPendingRequestsPerMonitor` | `1000` | `10` bis `100000` | Die Anfragen, die ein Monitor warten lässt. Darüber hinaus werden die ältesten wartenden übersprungen. |
| `INCOMING_REQUEST_MAX_PENDING_MEGABYTES_PER_MONITOR` | `incomingRequests.maxPendingMegabytesPerMonitor` | `16` | `1` bis `512` | Die Megabyte an Anfragen, die ein Monitor warten lässt. Darüber hinaus werden die ältesten wartenden übersprungen. |
| `INCOMING_REQUEST_MAX_REQUESTS_PER_JOB` | `incomingRequests.maxRequestsPerJob` | `100` | `1` bis `1000` | Die Anfragen, die ein Job prüft, bevor der Job des Monitors erneut eingereiht wird, hinter jedem Job, der schon wartet. |

Erhöhen Sie die ersten beiden für Absender, die in stärkeren Schüben senden, etwa ein Core-Switch, der ausfällt und auf einmal Tausende Warnungen auslöst, und senken Sie die zweite für ein kleines Valkey. Werden Anfragen übersprungen, nennt die Karte **Monitor-Zusammenfassung**, welche Grenze erreicht wurde. Ein Wert, der keine ganze Zahl in seinem Bereich ist, wird nicht verwendet: Der Standard gilt, und die App schreibt einen Hinweis ins Protokoll, der die Einstellung nennt.

## Nächste Schritte

:::cards
- [Prometheus Alertmanager](/docs/integrations/prometheus-alertmanager): Eine vollständige Einrichtung für eingehende Warnungen.
- [Grafana](/docs/integrations/grafana): Dasselbe für Grafana-Alarmierung.
- [Vorfall- & Warnmeldungsvorlagen](/docs/monitor/incident-alert-templating): Jede Variable, die in Titeln und Beschreibungen verfügbar ist.
- [JavaScript-Ausdrücke](/docs/monitor/javascript-expression): Syntax und Anführungsregeln von Ausdrücken.
:::
