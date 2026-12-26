# Wenn OneUptime keine Daten empfängt

Während OneUptime neu startet, aktualisiert wird oder einen Rückstand abarbeitet, erreicht nichts von dem, was Ihre Agents, Collectors, Sonden und Heartbeat-Sender schicken, Ihre Monitore. OneUptime zeichnet auf, wann das geschieht, und lastet diese Zeit nie einem Server, einem Host oder einer anderen Ressource an: Die Zeit wurde nicht überwacht, also ist sie keine Ausfallzeit.

## So funktioniert es

Jeder OneUptime-Prozess, der Daten entgegennimmt, zeichnet alle 30 Sekunden auf, dass er empfängt, solange er die Datenbanken erreicht, in denen er Daten ablegt. OneUptime lässt drei Arten von Zeit außen vor:

- Kein Empfang: Kein Prozess hat länger als 90 Sekunden etwas aufgezeichnet. OneUptime war gestoppt, startete neu, wurde aktualisiert oder erreichte eine seiner Datenbanken nicht.
- Neu verbinden: die ersten 2 Minuten, nachdem OneUptime wieder empfängt, während sich Agents neu verbinden und senden, was sie zurückgehalten haben.
- Aufholen: Solange die Warteschlange der noch zu verarbeitenden Daten mehr als eine Minute im Rückstand ist, die Zeit seit den ältesten Daten, die noch darin warten. Für Monitore, die Telemetrie lesen, zählen Daten, die noch gespeichert werden müssen, ebenso, gleich auf welchem Server sie warten.

```mermaid title="Zeit, die OneUptime außen vor lässt"
flowchart TB
    receiving["Empfang"] -->|"90 Sekunden keine Aufzeichnung"| down["Kein Empfang"]
    down -->|"ein Prozess zeichnet wieder auf"| grace["2 Minuten neu verbinden"]
    grace --> again["Empfang"]
```

Manche brauchen länger als diese 2 Minuten, bis sie sich wieder melden. OneUptime wartet auf sie, bevor sie als still gelten:

- Ein Infrastruktur-Agent aus einer Version vor 18.8.0 wartet womöglich 5 Minuten, bevor er es erneut versucht. Sein Server gilt frühestens 6 Minuten, nachdem OneUptime wieder empfängt, als offline. Dasselbe gilt für eine Sonde aus einer solchen Version, die während der Lücke gestartet wurde.
- Ein Cronjob, oder was sonst nach einem Zeitplan sendet, sendet nichts zweimal. Was er während der Lücke gesendet hat, ist verloren, und das Nächste kommt, wenn es an der Zeit ist. Monitore für eingehende Anfragen und eingehende E-Mails warten darauf noch einmal so lange, wie bei der Rückkehr von OneUptime schon nichts gekommen war, aber nicht länger als die Minuten in ihren Kriterien und höchstens eine Stunde.

Auf das, was schon vor der Lücke zu lange still war, wird nicht gewartet.

Ein Neustart, der weniger als 90 Sekunden dauert, ist keine Lücke: Collectors senden erneut, was sie nicht zustellen konnten.

## Was sich in dieser Zeit ändert

| Wo | Was OneUptime tut |
| --- | --- |
| Server- / VM-Monitore | Der Filter **Ist online** zählt nur die Minuten, in denen OneUptime empfing: Standardmäßig ist ein Server nach 3 Minuten Stille offline, die OneUptime hätte hören können. |
| Monitore für eingehende Anfragen und eingehende E-Mails | **Empfangen in Minuten** und **Nicht empfangen in Minuten** zählen nur die Minuten, in denen OneUptime empfing. Ist ein solches Kriterium erfüllt, nennt seine Begründung, wie viele der Minuten außen vor blieben. |
| Host-, Kubernetes-, Docker-, Metrik-, Log- und Trace-Monitore und die anderen Monitore, die Telemetrie lesen | Eine Prüfung, deren Zeitfenster Zeit ohne Empfang enthält, wartet, bis diese Zeit das Fenster verlassen hat, und nie länger als 15 Minuten nach ihrem Ende. Bis dahin ändert sich nichts: kein Statuswechsel, und kein Vorfall und keine Warnung wird eröffnet oder aufgelöst. Solange OneUptime im Rückstand ist, liest eine Prüfung bis zu den ältesten Daten, die noch warten, statt bis jetzt. |
| Filter mit **Diese Kriterien über einen Zeitraum hinweg auswerten** | Warten die Ergebnisse früherer Prüfungen seit mehr als einer Minute darauf, gespeichert zu werden, wird ein solcher Filter nicht bewertet: Er eröffnet nichts und löst nichts auf. Filter auf die neueste Prüfung werden bewertet wie immer. |
| Hosts, Cluster und der Rest des Inventars | Eine Ressource wird erst als **Getrennt** markiert, wenn ihre Stilleschwelle, bei den meisten 15 Minuten, verstrichen ist, während OneUptime empfing. |
| Sonden und KI-Agenten | Werden nach 3 Minuten Stille, während OneUptime empfing, als **Getrennt** markiert. |
| **Verfügbarkeit**-Diagramme von Hosts, Docker- und Podman-Hosts und Kubernetes-Clustern | Die Zeit wird als **Nicht überwacht** schattiert, und die Linie bricht dort ab, statt auf ausgefallen zu fallen. Das Uptime-Abzeichen lässt diese Zeit außen vor; ein Intervall mit Daten zählt weiterhin als verfügbar. |
| Uptime auf Statusseiten und SLOs | Beide werden aus Monitorstatus berechnet: ohne falschen Statuswechsel keine falsche Ausfallzeit. |

> [!NOTE]
> Zeit außen vor zu lassen heißt nicht, sie aufzufüllen. Eine Ressource wird nie als verfügbar angezeigt für Zeit, in der OneUptime sie nicht hören konnte: Diese Zeit wird schlicht nicht bewertet. Sobald OneUptime wieder empfängt, wird eine Ressource, die wirklich ausgefallen ist, ab dann danach bewertet, was sie sendet oder nicht sendet.

## Selbst gehostete Installationen

### Beim Start

Während ein OneUptime-Prozess startet, beantwortet er jede Anfrage außer seinen Statusprüfungen mit `503 Service Unavailable` und `Retry-After: 5`, und ein Browser erhält eine Seite, die sich selbst neu lädt. OpenTelemetry-Collectors und -SDKs senden eine solche Anfrage erneut, statt die Daten zu verwerfen. `/status/ready` schlägt fehl, bis der Prozess bereit ist, sodass Kubernetes ihm vorher keinen Datenverkehr schickt.

### Worker-Replikate

Ein Prozess zeichnet nur dann auf, dass OneUptime empfängt, wenn eingehender Datenverkehr ihn erreichen kann. Wenn Sie Replikate betreiben, die nur Warteschlangen abarbeiten und vor denen kein Ingress steht, setzen Sie dort `RECEIVES_INGRESS_TRAFFIC` auf `false`. Sonst zeichnen sie weiter auf, während alle Replikate ausgefallen sind, die Datenverkehr annehmen, und dieser Ausfall zählt wieder gegen Ihre Ressourcen. Das Helm-Chart setzt den Wert bereits auf seinen Worker-Pods, und ein einzelner OneUptime-Container braucht nichts.

```yaml title="Worker-Container"
env:
  - name: RECEIVES_INGRESS_TRAFFIC
    value: "false"
```

### Was aufgezeichnet wird

OneUptime beginnt mit dieser Aufzeichnung, wenn Sie auf eine Version aktualisieren, die sie enthält; Zeit davor wird bewertet wie immer. Solange kein Prozess aufzeichnet, dass er empfängt, gilt die Zeit seit der letzten Aufzeichnung höchstens eine Stunde lang als Lücke; danach zählt Stille wieder, sodass eine Aufzeichnung, die nicht mehr geschrieben wird, einen Ausfall Ihrer Ressourcen nicht lange verbergen kann. Startet OneUptime nach einer längeren Abwesenheit, beginnt die Stunde mit dem Start, sodass seine ersten Prüfungen nichts wegen der Zeit als offline einstufen, in der es selbst weg war. Aufzeichnungen werden 400 Tage aufbewahrt. Solange OneUptime sie nicht lesen kann, stuft es nichts als still oder offline ein, und das Log des Servers sagt, warum.

Für wartende Daten gilt eine ähnliche Grenze. Die Warteschlange zählt, solange OneUptime sie abarbeitet. Telemetrie, die noch gespeichert werden muss, zählt eine Stunde lang, und eine weitere Stunde, sobald ClickHouse sie wieder annimmt. Danach urteilen Monitore ohne das, was noch wartet, sodass eine Warteschlange oder Datenbank, die feststeckt, sie nicht lange zum Schweigen bringen kann, und das Log des Servers sagt, wann sie nicht mehr auf Telemetrie warten.

OneUptime zeichnet auch Telemetrie auf, die es angenommen und dann verloren hat, weil ClickHouse sie ablehnte, bis OneUptime aufgab. Diese Zeit wird wie die übrige ausgelassen. Versionen vor 18.8.0 hielten angenommene Telemetrie und eingereihte Jobs in Valkey, daher können ihre Aufzeichnungen auch besagen, dass Telemetrie dort zu lange gewartet hat, dass Valkey verloren hat, was es hielt, samt den Warteschlangen, die damals Jobs hielten, oder dass die Scrub-Regeln eines Projekts nicht gelesen werden konnten. „OneUptime-Zustand“ im Admin-Dashboard zeigt beide Aufzeichnungen der letzten Woche, jedes Mal mit Beginn, Ende, Dauer und Grund. Seine Liste dessen, was Aufmerksamkeit braucht, `npm run doctor` und `diagnose.sh` nennen jeden Fall noch einen Tag danach, und das Support-Paket enthält den letzten Monat beider Aufzeichnungen.

## Nächste Schritte

:::cards
- [Host-Überwachung](/docs/monitor/host-monitor): Bei den Metriken eines Hosts alarmieren.
- [Server- / VM-Überwachung](/docs/monitor/server-monitor): Erfahren, wenn der Agent eines Servers nicht mehr berichtet.
- [Eingehende-Anfrage-Überwachung](/docs/monitor/incoming-request-monitor): Einen Heartbeat in einen Totmannschalter verwandeln.
- [Aktualisierung](/docs/installation/upgrading): Eine selbst gehostete Installation aktualisieren.
:::
