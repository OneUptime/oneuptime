# Threat Intelligence (STIX/TAXII)

Ein Threat-Intel-Feed bringt bekannte bösartige IP-Adressen und Adressbereiche, Domains, URLs, E-Mail-Adressen und Datei-Hashes in OneUptime und sagt Ihnen, wenn Ihre [Sicherheitsereignisse](/docs/telemetry/security-events) eine davon erwähnen. Ein Feed liest eine Quelle: eine Liste von Indikatoren unter einer https-Adresse, etwa die kostenlosen Listen, die OneUptime mit einem Klick hinzufügt, eine TAXII-2.1-Sammlung von STIX-2.1-Indikatoren von Ihrem eigenen MISP-, OpenCTI- oder OpenTAXII-Server oder einem Anbieter, die Indikatoren, die Google SecOps in Ihren Ereignissen gefunden hat, oder die Entscheidungen, die eine Local API von [CrowdSec](/docs/integrations/crowdsec) hält.

:::cards
- [Eine kostenlose Liste hinzufügen](#eine-kostenlose-liste-hinzufügen): Feodo Tracker, Emerging Threats und die Tor-Exit-Nodes, mit einem Klick.
- [Einen Feed abonnieren](#einen-feed-abonnieren): Die Adresse einer Liste, eine TAXII-Sammlung, eine Google SecOps-Verbindung oder eine Local API von CrowdSec.
- [Was aufgenommen wird](#was-aufgenommen-wird): Die Indikatormuster, die OneUptime behält, Adressbereiche eingeschlossen, und wie lange.
- [Wie Treffer gefunden werden](#wie-treffer-gefunden-werden): Beim Eintreffen der Ereignisse markiert und jede Minute abgeglichen.
- [Bedrohungsstufen](#bedrohungsstufen): Wie die Konfidenz eines Indikators zu einem Schweregrad wird.
:::

## So funktioniert es

```mermaid title="Von einem Feed zur Warnung"
flowchart TB
    taxii["Eine Liste, eine<br/>TAXII-Sammlung, Google<br/>SecOps oder CrowdSec"] -->|"Abgefragt im<br/>Intervall des Feeds"| indicators["Indikatoren: IPs<br/>und Bereiche, Domains,<br/>URLs, E-Mails, Hashes"]
    events["Neue Sicherheits-<br/>ereignisse"] --> tag["Beim Eintreffen<br/>mit threat.*<br/>markiert"]
    indicators --> tag
    indicators --> match["Jede Minute gegen<br/>aktuelle Ereignisse<br/>abgeglichen"]
    match --> act["Ein Fall, eine Warnung,<br/>ein optionaler Vorfall<br/>und ein Befund"]
```

## Bevor Sie beginnen

- Für eine Liste eine `https`-Adresse, die eine Textdatei mit einem Indikator pro Zeile herunterlädt, frei zugänglich oder mit Benutzername und Passwort.
- Für einen TAXII-Feed ein TAXII-2.1-Server, der STIX-2.1-Objekte vom Typ `indicator` veröffentlicht, und die ID der abzufragenden Sammlung. Ein TAXII-Feed meldet sich anonym, mit einem Bearer-Token oder mit HTTP-Basic-Auth an.
- Für einen Google SecOps-Feed eine [Google SecOps-Verbindung](/docs/integrations/google-secops#den-verwalteten-connector-einrichten), deren Dienstkonto Indikatortreffer durchsuchen darf: Die Rolle `roles/chronicle.viewer` darf das.
- Für einen CrowdSec-Feed eine Local API von CrowdSec, die OneUptime erreichen kann, und den API-Schlüssel eines eigenen Bouncers für OneUptime: siehe [Die Entscheidungen von CrowdSec lesen](/docs/integrations/crowdsec#die-entscheidungen-von-crowdsec-lesen).
- Server, die ein TLS-Client-Zertifikat verlangen (Mutual TLS), wie CISA AIS, werden nicht unterstützt. Der öffentliche ATT&CK-Server von MITRE veröffentlicht Techniken und Gruppen statt Indikatoren, also bleibt ein Feed, der auf ihn zeigt, leer.
- Eine Rolle, die Feeds erstellen darf: Projektinhaber, Projektadministrator, Sicherheits-Administrator oder Sicherheits-Mitglied. Sicherheits-Betrachter kann Feeds und Indikatoren lesen. Siehe [Rollen](/docs/permissions/reference#rollen).

## Eine kostenlose Liste hinzufügen

Die Karte **Kostenlose Listen** unter **Threat Intel** fügt eine kostenlose Sperrliste mit einem Klick hinzu: Klicken Sie bei einer Liste auf **Liste hinzufügen**, und OneUptime erstellt einen Feed, der sie nach dem Zeitplan der Liste herunterlädt. Eine Liste, die das Projekt bereits liest, zeigt **Hinzugefügt**.

| Liste | Herausgegeben von | Gelesen | Konfidenz | Ein Treffer öffnet |
| --- | --- | --- | --- | --- |
| Feodo Tracker: Botnet-C2-Server | abuse.ch | Stündlich | 90, Critical | Einen Fall und eine Warnung |
| Emerging Threats: kompromittierte Hosts | Proofpoint Emerging Threats | Täglich | 70, High | Einen Fall und eine Warnung |
| Tor-Exit-Nodes | The Tor Project | Stündlich | 30, Low | Einen Fall |

Die Kachel einer Liste verlinkt ihre Nutzungsbedingungen: Feodo Tracker ist für jede Nutzung frei (CC0), und die Emerging-Threats-Liste steht unter BSD-Lizenz. Ein aus einer Liste hinzugefügter Feed wird wie jeder andere bearbeitet und gelöscht.

## Einen Feed abonnieren

:::steps
### Threat Intel öffnen

Öffnen Sie **Produkte → Sicherheitsereignisse → Erkennungen → Threat Intel**.

### Den Feed erstellen

Klicken Sie auf **Threat-Intel-Feed erstellen** und wählen Sie seine **Quelle**: **Liste von Indikatoren**, **TAXII-Sammlung**, **Google SecOps** oder **CrowdSec-Entscheidungen**. Der nächste Schritt fragt nur nach dieser Quelle: bei einer Liste die **Listen-URL** und **Anmeldung**, bei einer Sammlung **TAXII-Server** und **Anmeldung**, die **Google SecOps-Verbindung** oder bei CrowdSec die **URL der Local API** und den **Bouncer-API-Schlüssel**. **Bei Treffer** kommt zuletzt. Die Felder stehen in der Tabelle unten.

### Die erste Abfrage prüfen

Innerhalb von ein, zwei Minuten zeigt die Zeile des Feeds **Zuletzt abgefragt**, und **Zusammenfassung der letzten Abfrage** sagt, was die Abfrage geholt hat. Indikatoren erscheinen in der Tabelle **Indikatoren** unter den Feeds.
:::

| Feld | Was Sie eintragen |
| --- | --- |
| **Quelle** | Woher die Indikatoren kommen. Sie wird beim Erstellen des Feeds festgelegt: Ein Feed einer anderen Quelle ist ein neuer Feed. |
| **Listen-URL** | Für eine Liste: die `https`-Adresse einer Textdatei mit einer IP-Adresse oder einem Adressbereich, einer Domain, einer URL oder einem Datei-Hash pro Zeile. |
| **Konfidenz** | Für eine Liste oder CrowdSec: wie sicher sich die Quelle ist, 1 bis 100. Jeder ihrer Indikatoren erhält diesen Wert, und er bestimmt die [Bedrohungsstufe](#bedrohungsstufen); leer ist Medium. |
| **Google SecOps-Verbindung** | Für Google SecOps: die Verbindung, deren Schlüssel die Indikatoren liest, die Google SecOps gefunden hat. **Google SecOps verbinden** öffnet **Verbindungen**, wenn es keine gibt. |
| **URL der Local API** | Für CrowdSec: wo OneUptime seine Local API erreicht, wie die `api_url` eines Bouncers, etwa `http://127.0.0.1:8080`. Nutzen Sie `https`, wo immer die Verbindung ein Netzwerk durchquert. |
| **Bouncer-API-Schlüssel** | Für CrowdSec: der Schlüssel, den `sudo cscli bouncers add oneuptime-threat-intel` ausgibt, für einen eigenen Bouncer von OneUptime. |
| **TAXII-API-Root-URL** | Der TAXII-2.1-API-Root des Servers, etwa `https://taxii.example.com/api1/`. Sammlungen werden darunter adressiert. |
| **Sammlungs-ID** | Die Sammlung, die die Indikatoren veröffentlicht. |
| **Abfrageintervall (Minuten)** | Wie oft die Quelle gelesen wird: 1 bis 1440 Minuten, standardmäßig 60 und für CrowdSec 5. Eine Liste wird höchstens alle 15 Minuten gelesen. |
| **Mindestkonfidenz** | Für eine TAXII-Sammlung oder Google SecOps: Indikatoren mit niedrigerer Konfidenz werden übersprungen, 0 bis 100, 0 behält alles. Indikatoren ohne Konfidenz kommen immer durch. |
| **Anmeldung** | Wie sich OneUptime anmeldet: **Keine Anmeldung** für eine öffentliche Liste oder Sammlung, **Bearer-Token** für ein Token vom Betreiber einer Sammlung oder **Benutzername und Passwort** für HTTP-Basic-Auth. |
| **API-Token**, **Basic-Auth-Benutzername** und **Basic-Auth-Passwort** | Nur für die gewählte Anmeldung abgefragt. |
| **Bei Treffer einen Fall eröffnen** | Standardmäßig an: Jedes Ereignis, das einen Indikator nennt, eröffnet einen [Fall](/docs/telemetry/security-cases) zu diesem Indikator oder wird dem offenen Fall zugeordnet, der ihn bereits betrifft. |
| **Warnungen und Vorfälle** | Standardmäßig **Warnung erstellen**: Jeder getroffene Indikator öffnet eine Warnung. |
| **Warnungsschweregrad** | Der Schweregrad jeder Warnung, die dieser Feed öffnet. Lassen Sie ihn leer, um die Bedrohungsstufe jedes Indikators zu nehmen. |
| **Vorfall melden** oder **Beide** | Unter **Warnungen und Vorfälle**. Vorfälle steuern Bereitschaftseskalation, SLAs und Statusseiten, und für Indikatortreffer reichen meist Warnungen. |
| **Vorfallsschweregrad** | Wie **Warnungsschweregrad**, für Vorfälle. |
| **Bei Treffer Erkennungsbefund schreiben** | Standardmäßig an: Jeder Treffer schreibt einen Befund in den Ereignisstrom. |

Die Tokens, Schlüssel und Passwörter eines Feeds werden verschlüsselt und nach dem Speichern nie wieder angezeigt. Um sie zu ändern, wählen Sie **Anmeldedaten aktualisieren** in der Zeile des Feeds und dann **Bearer-Token**, **Benutzername und Passwort** oder **Keine Anmeldung**, was das Gespeicherte löscht: Ihre Wahl ersetzt die Anmeldung des Feeds, also löscht das Speichern eines Tokens ein gespeichertes Passwort, und umgekehrt. Eine Liste bietet kein Token an. Bei einem CrowdSec-Feed fragt **Anmeldedaten aktualisieren** nur nach einem neuen **Bouncer-API-Schlüssel**, und seine nächste Abfrage liest jede Entscheidung erneut. Gespeicherte Zugangsdaten werden immer nur an die Adresse gesendet, für die sie eingegeben wurden: Wer die Adresse ändert, gibt sie erneut ein.

### Wie ein Feed abgefragt wird

Jede Abfrage verlangt die seit der vorigen hinzugefügten Objekte, über den TAXII-Cursor `added_after`, und liest bis zu 10 Seiten zu 500 Objekten. Eine große Sammlung synchronisiert daher über mehrere Abfragen: **Zusammenfassung der letzten Abfrage** sagt, wenn noch Seiten übrig sind. Um eine große erste Synchronisierung früher abzuschließen, senken Sie das **Abfrageintervall (Minuten)**, bis auf 1, bis sie aufgeholt hat.

Abfragen geben sich mit dem User-Agent `OneUptime/<version> (+https://oneuptime.com)` zu erkennen. Antwortet die Firewall des Anbieters mit `403`, bitten Sie ihn, ihn zuzulassen: Viele Firewalls blockieren Anfragen, die wie ein namenloses Skript aussehen.

Ein deaktivierter Feed wird weder abgefragt noch abgeglichen. Die Indikatoren, die er schon hat, markieren weiter neue Ereignisse, bis sie ablaufen. Wenn Sie einen Feed löschen, treffen auch seine Indikatoren nicht mehr.

### Wie eine Liste gelesen wird

- Jede Abfrage lädt die ganze Liste herunter und liest sie Zeile für Zeile: den ersten Wert einer Zeile, bis zu einem Leerzeichen, Tabulator, Komma oder Semikolon. Zeilen, die mit `#`, `;` oder `//` beginnen, sind Kommentare, und ein Port nach einer Adresse oder Domain wird entfernt. Ein Adressbereich wie `198.51.100.0/24` ist ein einziger Indikator, den jede Adresse darin trifft: siehe [Adressbereiche](#adressbereiche).
- Ein Wert bleibt 2 Tage nach der Abfrage, die ihn zuletzt gelesen hat, ein aktiver Indikator, und ein Wert, den die Liste entfernt, trifft ab der nächsten Abfrage nicht mehr. Eine Liste, die sich nicht geändert hat, wird einmal am Tag neu geschrieben.
- Eine Liste umfasst höchstens 50.000 Indikatoren. **Zusammenfassung der letzten Abfrage** sagt, wie viele gelesen wurden und wie viele davon Adressbereiche sind, wie viele Zeilen übersprungen und wie viele ausgelassen wurden.
- Die Adresse muss `https` verwenden und unterliegt denselben ausgehenden Regeln wie eine Verbindung: In OneUptime Cloud wird eine private Adresse abgelehnt.
- Eine Liste hinter einer Anmeldung wird mit **Benutzername und Passwort** abgerufen, per HTTP-Basic-Auth, nie in ihrer Adresse. So stellt die CrowdSec Console die Sperrlisten bereit, die Sie abonnieren: siehe [Die Sperrlisten von CrowdSec lesen](/docs/integrations/crowdsec#die-sperrlisten-von-crowdsec-lesen).

### Wie Google SecOps gelesen wird

- Jede Abfrage liest die Indikatortreffer, die Google SecOps seit der vorherigen Abfrage aufgezeichnet hat, mit den Attributen von Mandiant: die getroffene Domain, Adresse oder den Datei-Hash, ihre Konfidenz, ihre Kategorie und die Kampagnen und Akteure, mit denen sie verbunden sind. Die erste Abfrage liest die letzten 7 Tage.
- Ein Indikator bleibt 30 Tage aktiv, nachdem Google SecOps ihn zuletzt gesehen hat, oder bis seine Quelle sagt, dass er nicht mehr aktiv ist, und einer, den ein Analyst in Google SecOps stummgeschaltet hat, trifft auch hier nicht mehr.
- Ein Treffer, den Google SecOps als aktiven Einbruch markiert, ist Critical, und einer mit hoher Priorität ist mindestens High.

### Wie die Entscheidungen von CrowdSec gelesen werden

- Der Feed liest den Entscheidungsstrom der Local API, `GET /v1/decisions/stream`, so wie einer ihrer Bouncer: jede geltende Entscheidung bei seiner ersten Abfrage und einmal alle 24 Stunden, und dazwischen, was sich seit der letzten Abfrage geändert hat.
- Jede Entscheidung ist ein Indikator, eine Adresse oder ein Bereich, bis die Entscheidung endet. Eine in CrowdSec gelöschte, mit `cscli decisions delete`, trifft ab der nächsten Abfrage nicht mehr.
- Jede Entscheidung wird gelesen, die der Community-Sperrliste und der Console eingeschlossen, außer den eigenen Banns von OneUptime ([Adressen mit CrowdSec sperren](/docs/integrations/crowdsec#adressen-mit-crowdsec-sperren)): Eine Sperre kommt nie als Intel zurück.
- Eine fehlgeschlagene Abfrage, eine neue **URL der Local API** und ein neuer **Bouncer-API-Schlüssel** lassen die nächste Abfrage jeweils jede Entscheidung erneut lesen, damit nichts fehlt, was CrowdSec gesendet hat.
- **Zusammenfassung der letzten Abfrage** sagt, ob die Abfrage jede Entscheidung oder nur die Änderungen gelesen hat, wie viele Indikatoren sie gelesen und aufgegeben hat und was sie übersprungen hat.

## Was aufgenommen wird

Aus einer TAXII-Sammlung behält OneUptime STIX-Objekte vom Typ `indicator`, deren Muster eine einfache Gleichheit auf einem dieser Typen ist. Eine Liste und Google SecOps liefern dieselben Typen:

| Typ | Beispielmuster |
| --- | --- |
| IPv4-Adresse (`ipv4-addr`) | `[ipv4-addr:value = '198.51.100.7']` |
| IPv6-Adresse (`ipv6-addr`) | `[ipv6-addr:value = '2001:db8::7']` |
| Domainname (`domain-name`) | `[domain-name:value = 'evil.example']` |
| URL (`url`) | `[url:value = 'http://evil.example/payload']` |
| E-Mail-Adresse (`email-addr`) | `[email-addr:value = 'billing@evil.example']` |
| Datei-Hash, SHA-256 (`file-hash-sha256`) | `[file:hashes.'SHA-256' = 'e3b0…b855']` |
| Datei-Hash, SHA-1 (`file-hash-sha1`) | `[file:hashes.'SHA-1' = 'da39…0709']` |
| Datei-Hash, MD5 (`file-hash-md5`) | `[file:hashes.MD5 = 'd41d…427e']` |

Mit `OR` verknüpfte Vergleiche, innerhalb eines `[...]` oder über mehrere hinweg, sind in Ordnung, und jeder Wert wird zu einem eigenen Indikator:

```text
[domain-name:value = 'evil.example' OR domain-name:value = 'evil2.example']
[ipv4-addr:value = '198.51.100.7'] OR [url:value = 'http://evil.example/x']
```

Jedes andere Muster, mit `AND`, `FOLLOWEDBY`, `NOT`, `LIKE`, `MATCHES`, `ISSUPERSET`, einer Zeitbedingung wie `WITHIN` oder einem anderen Objekttyp, wird vollständig übersprungen und in **Zusammenfassung der letzten Abfrage** als nicht unterstützt gezählt. Nur einen Teil eines `AND`-Musters zu übersetzen, würde weit mehr treffen, als der Autor des Feeds meinte.

### Adressbereiche

Ein Indikator kann einen Bereich von IPv4- oder IPv6-Adressen nennen: das `198.51.100.0/24` einer Liste, eine Entscheidung von CrowdSec zu einem Bereich oder ein STIX-Muster, auf eine der beiden Arten geschrieben, auf die STIX einen Bereich schreibt:

```text
[ipv4-addr:value ISSUBSET '198.51.100.0/24']
[ipv6-addr:value = '2001:db8::/32']
```

- Jede Adresse innerhalb des Bereichs trifft ihn, mit der eigenen Konfidenz des Bereichs, genau so lange, wie der Bereich aktiv ist: von seinem `valid_from` bis zu seinem `valid_until`, oder bis er widerrufen wird oder die Liste ihn entfernt. Die Adressen darin haben keine eigene Gültigkeit.
- Eine Adresse, die auch für sich allein oder zusätzlich in einem engeren Bereich gelistet ist, ist ein Treffer jedes dieser Indikatoren. Wo einer davon gewählt werden muss, bei der Markierung, die ein Ereignis beim Eintreffen erhält, gewinnt der mit der höchsten Konfidenz, und bei gleicher Konfidenz der engere: die Adresse selbst vor einem Bereich, ein `/24` vor dem `/16` um ihn herum.
- Ein Bereich wird auf eine einzige Art geschrieben gespeichert, als seine erste Adresse und seine Länge, also ist `198.51.100.77/24` gleich `198.51.100.0/24` und `2001:DB8:0:0::/32` gleich `2001:db8::/32`. Ein Bereich aus einer einzigen Adresse, etwa `/32`, ist diese Adresse. Eine IPv4-Adresse, die ein Ereignis als IPv6 schreibt, etwa `::ffff:198.51.100.9`, ist die IPv4-Adresse.
- Ein Bereich, der breiter ist als `/8` bei IPv4 oder `/16` bei IPv6, würde einen großen Teil des Internets treffen: Er wird übersprungen, in **Zusammenfassung der letzten Abfrage** gezählt und nie abgeglichen.
- Warnung, Fall und Befund eines Bereichs nennen die Adressen darin, die Ihre Ereignisse genannt haben, und auf diese Adressen wirkt ein Playbook, und ihr Risiko steigt.

### Wie lange ein Indikator aktiv bleibt

- Ein Indikator trifft von seinem `valid_from` bis zu seinem `valid_until`. Ohne `valid_until` bleibt er 365 Tage ab `valid_from` aktiv, und erneutes Abfragen verlängert das nicht.
- Ein widerrufener Indikator oder einer, der mit einem `valid_until` in der Vergangenheit aktualisiert wurde, trifft nicht mehr, sobald die Aktualisierung abgefragt ist. Ebenso ein Wert, den der Anbieter aus einem aktualisierten Muster entfernt.
- Wenn Sie **Mindestkonfidenz** oder **Konfidenz** eines Feeds ändern, liest er seine Quelle von Anfang an neu, und der neue Wert gilt für alle seine Indikatoren. Die unter dem neuen Minimum treffen nicht mehr.
- Werte werden in Kleinbuchstaben gespeichert und unabhängig von ihrer Schreibweise abgeglichen.

Die Tabelle **Indikatoren** listet Indikatoren so, wie sie gespeichert sind, mit einem **Status** von **Aktiv**, **Abgelaufen** oder **Widerrufen**. Ein erneut abgefragter Indikator kann eine Zeit lang doppelt erscheinen, und eine abgelaufene oder widerrufene Zeile bleibt gelistet, bis die Speicherbereinigung sie entfernt, bis zu etwa einem Monat nach ihrem Ablauf. Der Abgleich prüft immer Gültigkeit und Widerruf, also trifft eine solche Zeile nie.

## Wie Treffer gefunden werden

### Beim Eintreffen markiert

Jedes eingehende Sicherheitsereignis, ob von der Ingest-API oder einer Verbindung, wird vor dem Speichern mit Ihren aktiven Indikatoren abgeglichen. Gleicht eines seiner Observables (die IPs, Hosts, Domains, Hashes und Benutzer aus dem Ereignis) dem Wert eines Indikators oder ist es eine Adresse im Bereich eines Indikators, erhält das Ereignis diese Attribute:

| Attribut | Wert |
| --- | --- |
| `threat.matched` | Bei einem markierten Ereignis immer `"true"` |
| `threat.indicator_id` | Die ID des STIX-Indikators, `list` bzw. `google-secops` für diese Quellen, oder `crowdsec-decision:<id>` für eine Entscheidung von CrowdSec |
| `threat.indicator_type` | Der Typ des Indikators, etwa `ipv4-addr` oder `file-hash-sha256` |
| `threat.indicator_value` | Der getroffene Wert, in Kleinbuchstaben: bei einer Adresse innerhalb eines Bereichs der Bereich selbst |
| `threat.feed` / `threat.feed_id` | Der Feed, aus dem der Indikator kam |
| `threat.confidence` | Die STIX-Konfidenz des Indikators |
| `threat.match_count` | Wie viele Observables des Ereignisses einen Indikator getroffen haben |

Treffen mehrere Indikatoren ein Ereignis, füllt der mit der höchsten Konfidenz diese Werte, und bei gleicher Konfidenz der engere. Es sind gewöhnliche Attribute, also können Sie unter **Ereignisse** danach suchen, Monitore für Sicherheitsereignisse damit filtern und sie in Erkennungsregeln nutzen:

```yaml title="threat-intel-logon.yml"
title: High-confidence indicator in a successful logon
level: critical
detection:
  selection:
    threat.matched: 'true'
    threat.confidence|gte: 80
    className: Authentication
    statusName: Success
  condition: selection
```

Die Markierung kennt nur die Indikatoren, die beim Eintreffen eines Ereignisses existieren: Ereignisse werden später nie erneut markiert.

### Jede Minute abgeglichen

Jede Minute werden die aktiven Indikatoren jedes aktivierten Feeds mit den Ereignissen abgeglichen, die seit der vorigen Prüfung des Feeds eingetroffen sind, bis vor einer halben Minute, auch wenn sie bis zu einem Tag früher geschehen sind. Das erwischt Intel, die ankam, nachdem ein Ereignis markiert wurde.

- Die erste Prüfung deckt die letzten 15 Minuten ab. Nach einem Ausfall holen die Prüfungen höchstens die letzten 24 Stunden nach.
- Jedes Ereignis wird einmal geprüft. Intel, die danach ankommt, gilt nur für spätere Ereignisse.
- Eine Prüfung, die fehlschlägt, weil ihre Ereignisse nicht gelesen oder ein Fall, eine Warnung oder ein Vorfall nicht geschrieben werden können, wird jede Minute wiederholt und öffnet nichts doppelt. Was dreimal abgelehnt wird oder nach einer Stunde noch fehlschlägt, wird aufgegeben, und **Letzter Treffer-Fehler** des Feeds sagt einen Tag lang, was fehlt.
- Ein Ereignis, das mehr als einen Tag nach seinem Geschehen ankommt, wird beim Eintreffen markiert, aber nicht abgeglichen.
- Solange eingetroffene Ereignisse noch nicht gespeichert sind, warten die Prüfungen mit ihnen, wie es die Läufe der Erkennungsregeln tun: siehe [Sicherheitsereignisse](/docs/telemetry/security-events).
- Jede Prüfung erfasst jeden passenden Indikatorwert als Detection Finding, bis zu 10.000 pro Feed. Warnungen, Vorfälle und Fälle öffnen sich für die 100 Werte, die in den meisten Ereignissen gesehen wurden; die übrigen teilen sich einen Fall zum Feed, und **Letzter Treffer-Fehler** des Feeds nennt, wie viele passten.

### Was ein Treffer bewirkt

- Eine Warnung mit dem Titel `[Threat Intel] <feed name> — <indicator value>`, eine pro Feed und Wert, solange sie offen ist. Ist sie behoben, öffnet der nächste Treffer eine neue. Warnungen werden nicht automatisch behoben.
- Ein Vorfall, nur mit **Vorfall melden** oder **Beide** unter **Warnungen und Vorfälle**, auf dieselbe Weise dedupliziert.
- Ein Threat-Intel-Befund, mit **Bei Treffer Erkennungsbefund schreiben**: ein Ereignis `Detection Finding` (OCSF-Klasse 2004) vom Produkt `OneUptime Threat Intel`, mit der Bedrohungsstufe des Indikators als Schweregrad und diesen Attributen:

| Attribut | Wert |
| --- | --- |
| `oneuptime.threat.feed_id` / `oneuptime.threat.feed_name` | Der Feed |
| `oneuptime.threat.indicator_id` | Die ID des STIX-Indikators, `list` bzw. `google-secops` für diese Quellen, oder `crowdsec-decision:<id>` für eine Entscheidung von CrowdSec |
| `oneuptime.threat.indicator_type` / `oneuptime.threat.indicator_value` | Was getroffen hat |
| `oneuptime.threat.confidence` | Die Konfidenz des Indikators |
| `oneuptime.threat.match_count` | Wie viele Ereignisse hinter diesem Befund stehen |

Befunde werden selbst nie abgeglichen, also kann ein Treffer keinen weiteren auslösen.

## Bedrohungsstufen

Indikatoren haben keine Sigma-Stufe: Ihre STIX-`confidence` legt stattdessen eine Bedrohungsstufe fest.

| Konfidenz des Indikators | Bedrohungsstufe |
| --- | --- |
| 90 bis 100 | Critical |
| 70 bis 89 | High |
| 40 bis 69 | Medium |
| 1 bis 39 | Low |
| Nicht bewertet (0 oder fehlend) | Medium |

Ein nicht bewerteter Indikator zählt als Medium: Jemand hat ihn trotzdem in einen Feed aufgenommen. Die Bedrohungsstufe ist der Schweregrad des Befunds und wählt den Schweregrad der Warnung aus den Schweregraden Ihres Projekts, in dieser Reihenfolge:

1. Der **Warnungsschweregrad** (oder **Vorfallsschweregrad**) des Feeds, wenn gesetzt: Er gilt für jeden Treffer aus dem Feed.
2. Ihr Schweregrad, der nach der Bedrohungsstufe benannt ist, etwa High, unabhängig von der Schreibweise.
3. Nach Rang: Critical und High nehmen Ihren höchsten Schweregrad, Medium und Low Ihren niedrigsten.

Die Bedrohungsstufe gehört zu jedem Indikator, nicht zum Feed, also kann ein Feed in derselben Minute eine Warnung Critical und eine Low öffnen. **Mindestkonfidenz** filtert auf dieselbe Zahl: Ein Minimum von 70 behält nur Indikatoren High und Critical, plus nicht bewertete, die immer durchkommen.

## Die Treffer eines Feeds beobachten

Die Aktion **Monitor erstellen** in der Zeile eines Feeds öffnet einen neuen Monitor für Sicherheitsereignisse, der die Befunde des Feeds zählt: Ereignisklasse `Detection Finding`, gefiltert nach der ID des Feeds in `oneuptime.threat.feed_id` (nie nach seinem Namen, den eine Umbenennung ändern würde), über die letzte Stunde. Nutzen Sie ihn für einen plötzlichen Schwall von Treffern oder für einen sonst geschäftigen Feed, der verstummt.

## Aufbewahrung und Abrechnung

Indikatoren sind Konfiguration, keine Telemetrie, und werden nicht als aufgenommene Daten abgerechnet. Die Befunde, die ein Treffer schreibt, sind gewöhnliche Sicherheitsereignisse, die wie der Rest abgerechnet und aufbewahrt werden: Siehe [Sicherheitsereignisse](/docs/telemetry/security-events#aufbewahrung-und-abrechnung).

## Fehlerbehebung

:::details Nach einer Abfrage ist Letzter Fehler gesetzt
`401` oder `403`: Die Zugangsdaten sind falsch oder fehlen; ersetzen Sie sie mit **Anmeldedaten aktualisieren**. Ein `403` kann auch die Firewall des Anbieters sein, die den User-Agent blockiert. `404`: Prüfen Sie die **TAXII-API-Root-URL**, die meist auf einen Pfad wie `/api1/` endet, und die **Sammlungs-ID**. Der Fehler verschwindet bei der nächsten erfolgreichen Abfrage.
:::

:::details Der Feed wird abgefragt, aber keine Indikatoren erscheinen
Lesen Sie **Zusammenfassung der letzten Abfrage**. Keine Objekte geholt: Die Sammlung ist leer oder veröffentlicht keine Indikatoren. Nicht unterstützte Muster: Der Anbieter nutzt Musterfunktionen, die diese Seite als übersprungen nennt. Unter der Mindestkonfidenz: Senken Sie die **Mindestkonfidenz**. Bereits inaktiv: Der Anbieter hat Indikatoren gesendet, die schon widerrufen oder abgelaufen waren.
:::

:::details Indikatoren existieren, aber nichts trifft
Der Abgleich vergleicht den Wert eines Indikators mit den Observables eines Ereignisses, nicht mit jedem Feld: Öffnen Sie unter **Ereignisse** ein Ereignis, das hätte treffen sollen, und prüfen Sie, dass seine Observables den Wert enthalten. Nur Indikatoren mit dem Status **Aktiv** treffen. Lautet der **Status** des Feeds **Abgleich fehlgeschlagen**, zeigt **Fehler anzeigen** in seiner Zeile den Grund.
:::

:::details Letzter Fehler eines Listen-Feeds: Die Adresse antwortete mit einer Webseite
Die **Listen-URL** öffnet eine Seite, etwa eine Anmelde- oder Fehlerseite, nicht die Liste: Öffnen Sie sie in einem Browser und kopieren Sie die Adresse der Datei selbst. Eine Liste, deren Text keine IP-Adresse, Domain, URL und keinen Datei-Hash enthält, wird ebenso abgelehnt, und die Indikatoren des Feeds bleiben, wie sie waren.
:::

:::details Letzter Fehler eines Google SecOps-Feeds: HTTP 403
Das Dienstkonto der Verbindung darf keine Indikatortreffer durchsuchen: Erteilen Sie ihm `roles/chronicle.viewer`. Wurde die Verbindung gelöscht, sagt der Feed das: Bearbeiten Sie ihn und wählen Sie eine andere **Google SecOps-Verbindung**.
:::

:::details Letzter Fehler eines CrowdSec-Feeds: Die Local API hat den Bouncer-API-Schlüssel abgelehnt
Die Local API kennt keinen Bouncer mit diesem Schlüssel: Legen Sie einen mit `sudo cscli bouncers add oneuptime-threat-intel` an und speichern Sie seinen Schlüssel mit **Anmeldedaten aktualisieren**. `could not be reached` heißt, dass die Local API dort lauscht, wo OneUptime sie nicht erreicht, auf `127.0.0.1`, sofern `api.server.listen_uri` nichts anderes sagt, und `HTTP 404`, dass die **URL der Local API** nicht die einer Local API ist: Es ist die Adresse aus der `api_url` eines Bouncers, ohne `/v1`.
:::

:::details Ein Treffer hat keine Warnung geöffnet
**Warnungen und Vorfälle** steht auf **Vorfall melden** oder **Keines von beiden**, oder eine Warnung für denselben Feed und Wert ist noch offen, und spätere Treffer fließen in sie ein. Ein Projekt braucht mindestens einen Warnungsschweregrad, damit ein Feed Warnungen öffnet.
:::

## Nächste Schritte

:::cards
- [Sicherheitsereignisse](/docs/telemetry/security-events): Ereignisse senden, durchsuchen und Erkennungsregeln schreiben.
- [Google SecOps](/docs/integrations/google-secops): Die Erkennungen und Ereignisse von Chronicle hereinholen.
- [CrowdSec](/docs/integrations/crowdsec): Seine Entscheidungen als Feed lesen und die Adressen Ihrer Sperrliste darin bannen.
- [Berechtigungsreferenz](/docs/permissions/reference): Die Security-Rollen und was jede darf.
:::
