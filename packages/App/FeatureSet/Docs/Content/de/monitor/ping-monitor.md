# Ping-Überwachung

Ein Ping-Monitor prüft, ob ein Host auf Ping antwortet (ICMP-Echo-Anfragen), und misst die Umlaufzeit, den Paketverlust und den Jitter. Verwenden Sie ihn für Server, Router, Firewalls und andere Geräte, die Sie über einen Hostnamen oder eine IP-Adresse erreichen.

:::cards
- [Den Monitor erstellen](#einen-ping-monitor-erstellen): Sechs Schritte im Dashboard.
- [Konfigurationsoptionen](#konfigurationsoptionen): Der Host, das Zeitlimit und Wiederholungen.
- [Überwachungskriterien](#überwachungskriterien): Erreichbarkeit, Latenz, Paketverlust und Jitter.
- [Fehlerbehebung](#fehlerbehebung): Wenn der Host läuft, der Monitor aber offline meldet.
:::

## So funktioniert es

Bei jeder Prüfung sendet eine Sonde fünf Echo-Anfragen im Abstand von einer Fünftelsekunde an den Host. Kommt mindestens eine Antwort zurück, ist der Host online, und die Sonde hält die durchschnittliche Umlaufzeit als Antwortzeit fest, dazu den Paketverlust, den Jitter und die schnellste und langsamste Antwort. Kommt keine Antwort zurück, versucht es die Sonde erneut, bis zur Zahl der Wiederholungen, die Sie zulassen. Danach prüft OneUptime das Ergebnis anhand der Kriterien des Monitors.

```mermaid title="Eine Prüfung eines Hosts"
flowchart TB
    send["5 Echo-Anfragen senden"] --> reply{"Eine Antwort?"}
    reply -->|"Ja"| measure["Umlaufzeit, Paketverlust<br/>und Jitter festhalten"]
    reply -->|"Nein, Wiederholungen übrig"| send
    reply -->|"Nein, keine Wiederholungen mehr"| trace["Den Netzwerkpfad verfolgen"]
    measure --> criteria["Die Kriterien prüfen"]
    trace --> criteria
```

Schlägt eine Prüfung fehl, verfolgt die Sonde außerdem die Route zum Host, schlägt seinen Namen nach und hängt das Gefundene als **Netzwerkpfad zum Zeitpunkt des Fehlers** an das Ergebnis an, damit Sie sehen, wo die Route abgebrochen ist.

> [!NOTE]
> Manche Hosting-Anbieter blockieren ICMP auf den Maschinen, auf denen eine Sonde läuft. Eine Sonde, die überhaupt keine Pings senden kann, verbindet sich stattdessen mit dem TCP-Port `80` des Hosts. Ein Host, der die Verbindung annimmt oder ablehnt, ist online, und einer, der dort nicht mehr antwortet, ist offline. Paketverlust und Jitter werden dann nicht gemessen.

Eine Sonde, die ihre eigene Netzwerkverbindung verloren hat, meldet kein Ergebnis und kann Ihren Host daher nicht als offline markieren.

## Bevor Sie beginnen

- **Eine Rolle, die Monitore erstellen darf**: Projektinhaber, Projektadministrator, Projektmitglied, Monitor-Administrator oder Monitor-Mitglied oder eine benutzerdefinierte Rolle mit der Berechtigung Create Monitor.
- **Eine Sonde, die den Host erreicht**, mit ICMP auf dem Weg erlaubt. Die Standardsonden Ihres Projekts werden für jeden neuen Monitor ausgewählt. Steht eine Firewall vor dem Host, lassen Sie ICMP-Echo-Anfragen von den [Sonden-IP-Adressen von OneUptime Cloud](/docs/configuration/ip-addresses) zu. Ein Host in einem privaten Netzwerk braucht eine [benutzerdefinierte Sonde](/docs/probe/custom-probe) in diesem Netzwerk.

## Einen Ping-Monitor erstellen

:::steps
### Einen neuen Monitor beginnen

Gehen Sie zu **Monitore** und klicken Sie auf **Monitor erstellen**. Wählen Sie unter **Monitortyp** den Typ **Ping**.

### Den Host eingeben

Geben Sie unter **Hostname oder IP-Adresse** den Hostnamen oder die IPv4- oder IPv6-Adresse ein, die angepingt werden soll, etwa `example.com` oder `192.168.1.1`. Geben Sie nur den Host ein, ohne `http://` und ohne Port.

### Ihn benennen

Der **Name** wird aus Ihrer Eingabe gefüllt, etwa mit `example.com`. Behalten Sie ihn oder geben Sie einen eigenen ein, etwa `Core router`, und klicken Sie dann auf **Weiter**.

### Ihn testen

Klicken Sie auf **Monitor testen**: Der Test beginnt auf einer Sonde, die den Monitor prüft. Wählen Sie bei Bedarf unter **Sonde auswählen** eine andere und klicken Sie dann auf **Test ausführen**. **Überwachungs-Testergebnis** zeigt die Umlaufzeiten und den Paketverlust, die die Sonde gesehen hat. Es sagt auch, welches Kriterium die Antwort erfüllt und was folgen würde: der Status, der Vorfall oder die Warnung und wer benachrichtigt wird.

### Die Kriterien prüfen

**Kriterien** beginnt mit den [Standardkriterien](#standardkriterien): offline, wenn der Host nicht antwortet, online, wenn er antwortet. Ändern Sie sie bei Bedarf und klicken Sie dann auf **Weiter**.

### Sonden wählen und erstellen

Behalten oder ändern Sie die **Sonden** und das **Überwachungsintervall** (es beginnt bei **Alle 5 Minuten**) und klicken Sie dann auf **Monitor erstellen**. Die Seite des Monitors öffnet sich.
:::

## Konfigurationsoptionen

| Feld | Standard | Was eingetragen wird |
| --- | --- | --- |
| **Hostname oder IP-Adresse** | Keiner | Der Host, der angepingt wird, etwa `example.com`, `192.168.1.1` oder `2001:db8::1`. Ein Hostname wird bei jeder Prüfung aufgelöst, sodass der Monitor DNS-Änderungen folgt. |
| **Anfrage-Zeitlimit (Sekunden)** (unter **Weitere Felder**) | `5` | Wie lange bei jedem Versuch nach der letzten Echo-Anfrage auf eine Antwort gewartet wird. Das Maximum sind 60 Sekunden. |
| **Wiederholungen bei Fehlschlag** (unter **Weitere Felder**) | Standard der Sonde, meist `3` | Wie oft ein fehlgeschlagener Versuch wiederholt wird. Das Maximum ist 3. |

**Wiederholungen bei Fehlschlag** zählt die Wiederholungen _nach_ dem ersten Versuch, also führt `0` die Prüfung einmal aus und `2` bis zu dreimal. Bleibt das Feld leer, gilt der Standard der Sonde: 3, sofern `PROBE_MONITOR_RETRY_LIMIT` der Sonde nichts anderes sagt. Jeder Fehler wird wiederholt, Zeitüberschreitungen eingeschlossen, mit einer Pause von einer Sekunde zwischen den Versuchen. Auch eine erfolgreiche Prüfung, deren Antworten länger als 10 Sekunden gedauert haben, wird erneut geprüft.

Um eine feste IP-Adresse und nie einen Hostnamen zu beobachten, können Sie stattdessen einen [IP-Monitor](/docs/monitor/ip-monitor) verwenden. Er führt dieselbe Prüfung aus.

## Überwachungskriterien

Kriterien entscheiden, wann der Host als online, beeinträchtigt oder offline gilt und ob dabei ein Vorfall gemeldet oder eine Warnung erstellt wird. Jedes Kriterium prüft einen oder mehrere Filter:

| Filter | Bedingungen | Was er prüft |
| --- | --- | --- |
| **Ist online** | **Wahr**, **Falsch** | Ob mindestens eine Echo-Anfrage eine Antwort bekommen hat. |
| **Antwortzeit (in ms)** | **Größer als**, **Kleiner als**, **Größer als oder gleich**, **Kleiner als oder gleich** | Die durchschnittliche Umlaufzeit der Antworten. |
| **Paketverlust (in %)** | **Größer als**, **Kleiner als**, **Größer als oder gleich**, **Kleiner als oder gleich** | Der Anteil der fünf Echo-Anfragen, die keine Antwort bekommen haben. |
| **Jitter (in ms)** | **Größer als**, **Kleiner als**, **Größer als oder gleich**, **Kleiner als oder gleich** | Die Standardabweichung der Umlaufzeiten über die Pakete einer Prüfung. |
| **Zeitüberschreitung der Anfrage** | **Wahr**, **Falsch** | Ob der Ping bei jedem Versuch in ein Zeitlimit gelaufen ist. Dazu zählt auch ein Host, der als nicht erreichbar gemeldet wird, aber kein Ping, den die Sonde nicht senden konnte. |

Bei zwei oder mehr Filtern entscheidet **Abgleichsbedingung**, ob **Alle** zutreffen müssen oder **Beliebig** einer genügt. Die **Aktionen** eines Kriteriums legen fest, was es tut: den Monitorstatus ändern, eine Warnung erstellen, einen Vorfall melden oder mehreres davon.

### Standardkriterien

Ein neuer Ping-Monitor beginnt mit zwei Kriterien:

- **Offline** — der Host beantwortet keine der Echo-Anfragen oder ist nach allen Wiederholungen überhaupt nicht erreichbar. Der Monitor wird als **Offline** markiert und ein Vorfall namens „_Monitorname_ ist offline“ wird erstellt. Der Vorfall löst sich von selbst auf, wenn der Host wieder antwortet.
- **Online** — der Host antwortet. Der Monitor wird als **Betriebsbereit** markiert.

Kriterien werden von oben nach unten geprüft, und das erste zutreffende entscheidet, was passiert. Trifft keines zu, zeigt der Monitor seinen Standardstatus: **Betriebsbereit**, sofern Sie unter **Weitere Felder** unterhalb der Kriterien keinen anderen wählen.

Ein Host, der keine der Echo-Anfragen beantwortet, hat einen Paketverlust von 100 %, also trifft auch ein Kriterium für **Paketverlust (in %)** auf ihn zu. Setzen Sie es unter das Kriterium für **Ist online**, damit der Host als offline und nicht nur als beeinträchtigt markiert wird. Steht es darüber, prüft OneUptime trotzdem zuerst das Kriterium für **Ist online**, wenn keine Antwort zurückkommt.

### Über einen Zeitraum auswerten

**Diese Kriterien über einen Zeitraum hinweg auswerten** ist ein Kontrollkästchen unter einem Filter, angeboten für **Ist online**, **Antwortzeit (in ms)**, **Paketverlust (in %)**, **Jitter (in ms)** und **Zeitüberschreitung der Anfrage**. Schalten Sie es ein, um ein Fenster vergangener Prüfungen statt nur der letzten zu beurteilen: Wählen Sie unter **Auswerten** eine Aggregation und unter **Für die letzten** ein Fenster von 2 Minuten bis 24 Stunden.

| Aggregation | Trifft zu, wenn |
| --- | --- |
| **Durchschnitt**, **Summe**, **Maximalwert**, **Minimalwert**, **Perzentil** | Dieser Wert über das Fenster die Bedingung erfüllt, etwa die p95-Antwortzeit. Nur für numerische Filter. |
| **Alle Werte** | Jede Prüfung im Fenster die Bedingung erfüllt. |
| **Beliebiger Wert** | Mindestens eine Prüfung im Fenster die Bedingung erfüllt. |
| **Anzahl**, **Prozentsatz**, **Statuswechsel** | Wie viele Prüfungen die Bedingung erfüllt haben, ihr Anteil oder wie oft sie zwischen Erfüllen und Nichterfüllen gewechselt haben, wird mit der darunter eingestellten Zahl verglichen. |
| **Vorherige Prüfung** | Diese Prüfung, verglichen mit der vorherigen Prüfung der Sonde, wie unter **Änderung gegenüber der vorherigen Prüfung** eingestellt: etwa eine Antwortzeit, die mehr als 50 % darüber liegt. Ein Filter, der wahr oder falsch ist, trifft bei der Prüfung zu, die die Bedingung zu erfüllen begann. |

Die Option **Alle Werte** trifft erst zu, wenn das Fenster wirklich mit Daten gefüllt ist. Ein gerade erstellter Monitor oder einer, dessen Prüfungen nicht mehr aufgezeichnet wurden, hat nicht genug Verlauf, um etwas über die letzten N Minuten zu sagen, daher wartet das Kriterium, statt auf dem einen vorhandenen Messwert anzuschlagen. **Beliebiger Wert** ist die Einstellung für „sag mir sofort, wenn eine einzige Prüfung den Grenzwert verletzt“ und schlägt weiterhin sofort an.

**Zeitüberschreitung der Anfrage** ist keine Zahl, die OneUptime aufzeichnet. OneUptime zeichnet deshalb auf, ob der Filter bei jeder Prüfung zutraf, und beurteilt das Fenster anhand dieser Aufzeichnung mit **Alle Werte** oder **Beliebiger Wert**. Oder OneUptime zählt sie mit **Anzahl**, **Prozentsatz** oder **Statuswechsel**. Mit **Vorherige Prüfung** trifft der Filter bei der Prüfung zu, bei der er zu passen begann.

Wählen Sie das Fenster länger als das Überwachungsintervall, damit es mehrere Prüfungen enthält: Ein Monitor, der alle 5 Minuten geprüft wird, hat in jedem 5-Minuten-Fenster nur eine einzige Prüfung.

**Bei keinen Daten** entscheidet, was passiert, solange das Fenster das Kriterium nicht stützen kann:

| Option | Was passiert | Wofür |
| --- | --- | --- |
| **Ignore** (Standard) | Das Kriterium trifft nicht zu. | Gewöhnliche Schwellenwert-Warnungen. |
| **Auslöser** | Die fehlenden Daten zählen als das Problem. | Prüfungen, bei denen Stille selbst ein Fehler ist. |
| **Treat As Zero** | Das Fenster wird als einzelne Null verglichen. | Zähler, bei denen keine Ereignisse wirklich null bedeutet. |

### Beispielkriterien

| Ziel | Filter | Bedingung | Wert |
| --- | --- | --- | --- |
| Offline, wenn der Host nicht erreichbar ist | **Ist online** | **Falsch** | — |
| Warnen, wenn die Latenz hoch ist | **Antwortzeit (in ms)** | **Größer als** | `200` |
| Den Host bei einer verlustbehafteten Verbindung als beeinträchtigt markieren | **Paketverlust (in %)** | **Größer als** | `20` |
| Bei einer instabilen Verbindung warnen | **Jitter (in ms)** | **Größer als** | `30` |

Um nur zu warnen, wenn die Latenz hoch bleibt, schalten Sie für den Antwortzeit-Filter **Diese Kriterien über einen Zeitraum hinweg auswerten** ein und wählen Sie **Alle Werte** über **5** Minuten.

## Fehlerbehebung

:::details Der Host läuft, aber der Monitor meldet offline
Der Host oder eine Firewall davor beantwortet keine ICMP-Echo-Anfragen der Sonde. Viele Server und Cloud-Netzwerke verwerfen Ping standardmäßig. Lassen Sie ICMP-Echo-Anfragen von den Sonden zu, oder beobachten Sie stattdessen einen Dienst auf dem Host mit einem [Port-Monitor](/docs/monitor/port-monitor). **Netzwerkpfad zum Zeitpunkt des Fehlers** zeigt bei der fehlgeschlagenen Prüfung, wie weit die Route gekommen ist.

Zeigt das Ergebnis der Prüfung **Geprüft mit**, konnte die Sonde keine Pings senden und hat sich stattdessen mit TCP-Port `80` verbunden. Ein Host, der dort schon geantwortet hat und jetzt schweigt, gilt als offline. Führen Sie den Monitor auf einer Sonde aus, die Pings senden kann.
:::

:::details Keine Sonde kann diesen Monitor prüfen
Keine seiner Sonden kann Pings senden, und der Host antwortet auch auf TCP-Port `80` nicht, daher sagt nichts, ob er erreichbar ist. Der Status des Monitors bleibt der zuletzt aufgezeichnete, und nach 15 Minuten werden seine Eigentümer benachrichtigt. Die Seite der Sonde sagt unter **Selbstprüfungen**, warum sie nicht pingen kann. Führen Sie den Monitor auf einer Sonde aus, die es kann, oder geben Sie dieser ihre Pings zurück: siehe [was eine Sonde zum Pingen braucht](/docs/probe/custom-probe#was-eine-sonde-zum-pingen-braucht).
:::

:::details Die Prüfung schlägt fehl mit „This probe could not resolve“ für den Host
Der DNS-Server der Sonde kennt den Hostnamen nicht. Prüfen Sie den Namen, oder geben Sie stattdessen die IP-Adresse ein. Ein Name, der nur in Ihrem Netzwerk aufgelöst wird, braucht dort eine [benutzerdefinierte Sonde](/docs/probe/custom-probe).
:::

:::details Paketverlust und Jitter sind leer
Ist nur der Jitter leer, hat der Host keine der Echo-Anfragen beantwortet: Der Paketverlust beträgt 100 %, und ohne Antworten gibt es keinen Jitter.

Sind beide leer, hat die Sonde keine Pings gesendet. Eine Sonde, die keine Pings senden kann, prüft stattdessen den TCP-Port `80`, der beides nicht misst. Führen Sie den Monitor auf einer Sonde aus, die ICMP senden darf.

Das Ergebnis der Prüfung sagt das unter **Geprüft mit**, mit dem Grund der Sonde. Um einer [benutzerdefinierten Sonde](/docs/probe/custom-probe#was-eine-sonde-zum-pingen-braucht) ihre Pings zurückzugeben, gewähren Sie ihrem Container `CAP_NET_RAW` oder setzen Sie `net.ipv4.ping_group_range` und starten Sie sie dann neu; wo ihr Netzwerk ICMP blockiert, erlauben Sie ausgehendes ICMP von ihr. Die Seite der Sonde zeigt unter **Selbstprüfungen**, ob sie Pings senden kann. Eine globale Sonde betreibt, wer Ihren OneUptime-Server betreibt, nicht Ihr Projekt, daher nennt ihr Ergebnis keinen Grund: Wählen Sie unter **Konfiguration → Sonden & Intervall** eine andere Sonde, etwa eine benutzerdefinierte Sonde, die Pings senden kann.
:::

## Nächste Schritte

:::cards
- [IP-Überwachung](/docs/monitor/ip-monitor): Eine feste IPv4- oder IPv6-Adresse beobachten.
- [Port-Überwachung](/docs/monitor/port-monitor): Einen Dienst auf dem Host prüfen, nicht nur den Host.
- [Benutzerdefinierte Sonden](/docs/probe/custom-probe): Hosts in Ihrem eigenen Netzwerk anpingen.
- [Vorfälle](/docs/incidents/index): Was passiert, nachdem der Monitor einen gemeldet hat.
:::
