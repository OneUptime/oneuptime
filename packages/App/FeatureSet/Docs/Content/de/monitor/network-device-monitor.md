# Netzwerkgeräte-Überwachung

Überwachen Sie Switches, Router, Firewalls, Access Points, PDUs, Kameras und Drucker: alles mit einer Adresse in Ihrem Netzwerk, ob es SNMP spricht oder nicht.

Fügen Sie ein Gerät mit seiner Adresse und einer Sonde hinzu, und die Sonde pingt es nach Zeitplan an: Das Gerät erhält einen Status (erreichbar oder ausgefallen), einen Platz auf der Netzwerkkarte und eine Stimme in der Integrität seines Standorts. Geben Sie ihm SNMP-Anmeldedaten, und dieselbe Sonde fragt es zusätzlich per SNMP-Walk ab: Schnittstellen und die Optiken darin, Hardware-Inventar, LLDP- und CDP-Nachbarn sowie Integritäts-OIDs. Fügen Sie einen Monitor hinzu, oder eine Warnungsrichtlinie für eine ganze Flotte, und seine Abfragen und Traps lösen Vorfälle und Warnungen aus.

:::cards
- [Ein Gerät hinzufügen](#ein-netzwerkgerät-hinzufügen): Seine Adresse und eine Sonde, auf einer Seite.
- [Ein Netzwerk erkennen](#geräte-mit-einem-netzwerkscan-erkennen): Einen Adressbereich durchsuchen und importieren, was antwortet.
- [Geräte per SNMP auslesen](#snmp-anmeldedaten-und-anmeldedatenprofile): Schnittstellen, Optiken, Inventar und Integrität.
- [Gewarnt werden](#warnungen): Ein Monitor für ein Gerät, eine Richtlinie für eine Flotte.
- [Die Karte ansehen](#netzwerktopologie): Nachbarn live gezeichnet, als PDF exportiert.
- [Ein Problem beheben](#fehlerbehebung): Ausstehende Geräte, fehlschlagende Walks, fehlende Traps.
:::

## So funktioniert es

```mermaid title="Wie ein Netzwerkgerät überwacht wird"
flowchart TB
    Probe["Sonde im Netzwerk<br/>des Geräts"]
    Device["Netzwerkgerät"]
    Data["Status, Metriken,<br/>Schnittstellen, Karte"]
    Monitor["Netzwerkgerät-<br/>Monitor"]
    Policy["Warnungsrichtlinie"]
    Incident["Vorfall oder Warnung"]
    Probe -->|"Ping, bei<br/>jeder Abfrage"| Device
    Probe -->|"SNMP-Walk, mit<br/>Anmeldedaten"| Device
    Device -->|"SNMP-Traps"| Probe
    Device --> Data
    Data --> Monitor
    Policy --->|"Stellt bereit"| Monitor
    Monitor -->|"Kriterium erfüllt"| Incident
```

Gerät und Monitor haben unterschiedliche Aufgaben:

| Teil | Was er tut | Wann Sie ihn brauchen |
| --- | --- | --- |
| Das Gerät | Seine Sonde fragt es nach dem eigenen Zeitplan des Geräts ab. Jede Abfrage erfasst Erreichbarkeit, Ping-Round-Trip-Zeit und Paketverlust; eine Abfrage mit SNMP-Anmeldedaten liest zusätzlich Identität, Schnittstellen, Nachbarn und Integritäts-OIDs des Geräts. | Immer: Das Gerät ist das, was Sie hinzufügen. |
| Ein Monitor | Wertet Kriterien gegen jedes Abfrageergebnis und jeden Trap des Geräts aus und eröffnet Vorfälle und Warnungen. | Nur für Vorfälle und Warnungen. Status, Inventar, Diagramme und die Karte brauchen keinen Monitor. |

## Bevor Sie beginnen

- **Eine Sonde, die das Gerät erreicht.** Die Sonde pingt und fragt das Gerät aus ihrem eigenen Netzwerk ab, ein Gerät an einer privaten Adresse braucht also eine [benutzerdefinierte Sonde](/docs/probe/custom-probe) in diesem Netzwerk: Eine Sonde im öffentlichen Internet erreicht es nicht.
- **SNMP, für mehr als Ping.** Optional. Ein v1- oder v2c-Community-String oder ein SNMPv3-Benutzer auf dem Gerät, mit UDP 161 offen von der Sonde aus. Ohne SNMP wird das Gerät nur angepingt.
- **Traps, Syslog und Flows.** Optional. Die Sonde nimmt SNMP-Traps auf UDP 162 an, Syslog auf UDP und TCP 5140 und Flow-Datensätze auf UDP 2055, 4739 und 6343; öffnen Sie diese Ports von Ihren Geräten zur Sonde.

## Die Netzwerkübersicht

**Netzwerk → Übersicht** ist der Einstieg in den Netzwerkbereich, und sie beginnt mit der Antwort: einem Satz, der sagt, ob Ihr Netzwerk gesund ist, und wenn nicht, was falsch ist, die schlimmste Nachricht zuerst.

| Was sie sagt | Wann |
| --- | --- |
| **3 Geräte sind ausgefallen** | Die Sonde oder der Monitor eines Geräts erreicht es nicht. |
| **2 Standorte erfordern Aufmerksamkeit** | Jedes Gerät antwortet, aber die Integrität eines Standorts ist nicht betriebsbereit. |
| **5 Schnittstellen sind ausgefallen** | Jedes Gerät antwortet, aber Ports sind dunkel. |
| **2 Geräte melden ihre Details nicht** | Sie antworten auf Ping, aber ihr SNMP-Walk schlägt fehl, ihre Schnittstellen und ihre Integrität werden also nicht aktualisiert: meist die Anmeldedaten. |
| **Warten auf die erste Prüfung** | Geräte wurden hinzugefügt, und ihre Sonde hat sie noch nicht geprüft. |
| **Alle 40 Geräte sind erreichbar** | Jedes Gerät antwortet. Geräte, die noch auf ihre erste Prüfung warten, werden in einer eigenen Zeile gezählt. |

Darunter sagt eine Zeile, ob irgendetwas einen Vorfall auslöst, wenn ein Gerät ausfällt: wie viele [Warnungsrichtlinien](#warnungsrichtlinien) aktiv sind, oder ein Link **Warnungen einrichten**, wenn keine aktiv ist. Die Schaltflächen **Gerät hinzufügen** und **Geräte erkennen** daneben öffnen die jeweiligen Formulare, und die Kacheln und Listen darunter liefern die Details: Geräte und Standorte, die Aufmerksamkeit brauchen, die Flotte nach Hersteller und die letzten Scans.

Solange noch nichts hinzugefügt wurde, führt die Übersicht stattdessen durch drei Schritte. **Eine Sonde in Ihrem Netzwerk einrichten**: Eine Sonde pingt und durchläuft Ihre Geräte aus deren Netzwerk heraus, daher benennt **Sonde hinzufügen** eine, zeigt den Befehl, der sie startet, und beobachtet, wie sie sich verbindet. **Ihre Geräte einbinden**: **Geräte erkennen** durchsucht einen Adressbereich, damit Sie auswählen können, was Sie hinzufügen, am besten für ein ganzes Netzwerk oder einen neuen Standort, und **Ein einzelnes Gerät hinzufügen** fügt eines über seine IP-Adresse oder seinen Hostnamen hinzu. **Benachrichtigt werden, wenn ein Gerät ausfällt**: **Warnungen einrichten** öffnet die [Warnungsrichtlinien](#warnungsrichtlinien), wo die empfohlene Richtlinie einen Klick entfernt ist. Auf OneUptime Cloud braucht das [Hinzufügen einer Sonde](/docs/probe/custom-probe) den Growth-Tarif: Darunter sagt der Schritt das und verlinkt stattdessen auf Ihre Abrechnungseinstellungen, und die eigenen Sonden von OneUptime im Internet können weiterhin Geräte mit einer öffentlichen Adresse prüfen.

Das Netzwerkmenü zeigt, was Sie täglich öffnen: **Übersicht**, **Geräte**, **Standorte**, **Karte**, **Datenverkehr**, **Ereignisse** und **Erkennung**. Der Rest ist in Abschnitte eingeklappt, und ein Abschnitt öffnet sich von selbst auf jeder seiner Seiten:

| Abschnitt | Seiten |
| --- | --- |
| **Topologie** | **Gerätetopologie**, **Erkannte Geräte**, **Latenzmatrix**, **Standortverbindungen**, **Geräteverbindungen** |
| **Regeln** | **Regeln für automatischen Import**, **Standortzuweisungsregeln**, **Benennungsregeln**, **Eigentümerregeln**, **Beschriftungsregeln**, **Verbindungsregeln**, **Audit-Protokolle** |
| **Einstellungen** | **Warnungsrichtlinien**, **SNMP-Anmeldedaten**, **Geräterollen**, **Standorttypen**, **Adressnamen**, **OID-Erfassungsvorlagen** |
| **Erweitert** | **SNMP-Walk**, **Archivierte Geräte** |

## Ein Netzwerkgerät hinzufügen

:::steps
### Die Geräteliste öffnen
Gehen Sie zu **Netzwerk → Geräte** und klicken Sie auf **Gerät hinzufügen**. **Gerät hinzufügen** in der Netzwerk-**Übersicht** öffnet dasselbe Formular.

### Die Adresse des Geräts eingeben
Geben Sie unter **Hostname** seine IP-Adresse oder seinen Hostnamen ein. Lassen Sie **Name** leer, um das Gerät nach seinem Hostnamen zu benennen.

### Standort und Sonde prüfen
Wählen Sie den **Standort** des Geräts, wenn Sie Standorte verwenden. **Sonde** füllt sich mit der Standardsonde des Standorts oder mit der einzigen benutzerdefinierten Sonde des Projekts; achten Sie darauf, dass sie das Gerät erreicht.

### Das Gerät hinzufügen
Klicken Sie auf **Gerät hinzufügen**. Innerhalb weniger Minuten pingt die Sonde das Gerät an, und sein Status wird **Up** oder **Ausgefallen**. Mit SNMP-Anmeldedaten füllt sich nach dem ersten erfolgreichen Walk auch seine Übersicht mit der Identität, den Schnittstellen und der Integrität des Geräts.
:::

Das Formular ist eine Seite — der Hostname, ein Name, der Standort und die Sonde —, darunter eingeklappt **SNMP** und **Weitere Felder**. Es fragt nicht, wie das Gerät überwacht wird: Jedes Gerät, das Sie hinzufügen, wird von seiner Sonde abgefragt, und die [Überschreibung mit gebundenem Monitor](#die-überschreibung-mit-gebundenem-monitor) befindet sich für die wenigen Geräte, die sie brauchen, auf der **Einstellungen**-Seite des Geräts.

Die Details eines Geräts — Name, Beschreibung, Rolle, Standort, Beschriftungen und Adressen — bearbeiten Sie danach an einer Stelle: in der Karte **Geräteeinstellungen** auf seiner **Einstellungen**-Seite. Die Karte **Gerätedetails** in seiner Übersicht zeigt sie an, mit einem Link **In den Einstellungen bearbeiten**.

### Das Gerät

| Feld | Beschreibung | Pflichtfeld |
| --- | --- | --- |
| Hostname | Die IP-Adresse oder der Hostname, den die Sonde anpingt und per SNMP abfragt, sobald das Gerät Anmeldedaten hat. | Ja |
| Name | Ein sprechender Name, etwa core-switch-01. Lassen Sie ihn leer, und das Gerät wird nach seinem Hostnamen benannt. Die API macht es genauso: Ein ohne Namen angelegtes Gerät wird nach seinem Hostnamen benannt. | Nein |
| Standort | Der [Netzwerkstandort](/docs/monitor/network-sites), an dem sich das Gerät befindet. Die Integrität des Standorts ergibt sich aus seinen Geräten und Monitoren, und ein Standort mit Standardsonde füllt die Sonde unten aus. | Nein |
| Sonde | Die Sonde, die dieses Gerät anpingt, es per SNMP abfragt, wenn es Anmeldedaten hat, und seine Traps, sein Syslog und seine [Flow-Datensätze](/docs/monitor/network-traffic) empfängt. Sie muss das Gerät direkt erreichen: Eine Sonde im öffentlichen Internet erreicht keine private Adresse. | Ja |

**Sonde** füllt sich, wo es geht, von selbst: Ein Projekt mit genau einer benutzerdefinierten Sonde beginnt mit dieser, und die Auswahl eines Standorts ersetzt sie durch die [Standardsonde des Standorts](/docs/monitor/network-sites#überwachungsstandards). Eine Sonde, die Sie selbst gewählt haben, überschreibt sie nie. Legen Sie an Ihren Standorten eine Standardsonde fest, und ein Gerät lässt sich allein mit seiner Adresse hinzufügen. Ohne eigene Sonde sagt das Feld das einem Projekt: **Sonde hinzufügen** daneben öffnet den Dialog der Übersicht in einem neuen Tab, sodass das Formular bleibt, wie Sie es verlassen haben, und die eigenen Sonden des Projekts stehen in der Liste zuerst, unter **Ihre Sonden**.

### Weitere Felder (eingeklappt)

| Feld | Beschreibung | Pflichtfeld |
| --- | --- | --- |
| Beschreibung | Freitext. | Nein |
| Geräterolle | Core-Switch, Access-Switch, Firewall und so weiter. Sie legt die Ebene des Geräts auf der Karte fest, dazu die Form und das Symbol, mit denen die Karte es zeichnet, und grenzt Warnungsrichtlinien ein. | Nein |
| MAC-Adresse | Die eigene MAC des Geräts. Die Karte setzt damit ein Gerät, das weder LLDP noch CDP spricht, an den Switch-Port, der es gelernt hat; siehe [Nur angepingte Geräte und ihr Switch-Port](#nur-angepingte-geräte-und-ihr-switch-port). Meist für Sie aus der ARP-Tabelle eines Routers gelernt. | Nein |
| Zusätzlich einen Ping-Monitor für Vorfälle erstellen | Die Sonde pingt das Gerät bereits an und gibt ihm einen Status; ein Ping-Monitor macht aus fehlgeschlagenen Pings einen Vorfall. Kreuzen Sie es an, und beim Speichern wird einer auf den Hostnamen angelegt und an das Gerät gebunden. Er zählt für Ihren Tarif, und seine Vorfälle bleiben aus, bis Sie sie auf der Seite des Monitors einschalten. | Nein |

Das Ankreuzen des Ping-Monitors zeigt **Ping von Sonden**, die eigenen Sonden des Monitors. Sie müssen das Netzwerk des Geräts erreichen; lassen Sie das Feld leer, um die Standardsonden des Projekts zu verwenden. Um für viele Geräte auf einmal zu warnen, verwenden Sie stattdessen [Warnungsrichtlinien](#warnungsrichtlinien).

### SNMP (eingeklappt, optional)

Lassen Sie den Abschnitt eingeklappt, und das Gerät wird nur angepingt: Der eingeklappte Abschnitt sagt das in einem Satz. Das Gerät erhält trotzdem ab der ersten Abfrage einen Status und steht in seinem Standort und auf der Karte, hat aber keine Schnittstellen, kein Inventar und keine Integritäts-OIDs, bis es Anmeldedaten hat. Öffnen Sie den Abschnitt, um einen Community-String oder einen v3-Benutzer einzugeben oder ein gespeichertes Anmeldedatenprofil auszuwählen.

:::tabs
@tab SNMP v1 / v2c
| Feld | Beschreibung | Pflichtfeld |
| --- | --- | --- |
| SNMP-Version | V1, V2c oder V3. | Ja, beginnt mit V2c |
| SNMP-Community-String | Der v1- oder v2c-Community-String, etwa `public`. | Nein: leer heißt nur Ping |
| SNMP-Port | Der UDP-Port, auf dem der Agent lauscht. Steht er auf 161, gilt der Port des Anmeldedatenprofils, das das Gerät verwendet. | Nein, standardmäßig 161 |
| SNMP-Anmeldedatenprofil | Ein gespeicherter Satz von Anmeldedaten, statt sie hier einzugeben. | Nein |
@tab SNMPv3
| Feld | Beschreibung | Pflichtfeld |
| --- | --- | --- |
| SNMP-v3-Sicherheitsstufe | No Auth, No Priv; Auth, No Priv; oder Auth, Priv. | Ja |
| SNMP-v3-Benutzername | Der auf dem Gerät eingerichtete Sicherheitsname (Benutzer). | Ja: leer heißt nur Ping |
| SNMP-v3-Authentifizierungsprotokoll | MD5, SHA, SHA-256 oder SHA-512. | Mit Authentifizierung |
| SNMP-v3-Authentifizierungsschlüssel | Die Authentifizierungs-Passphrase. | Mit Authentifizierung |
| SNMP-v3-Privacy-Protokoll | DES, AES oder AES-256. | Mit Verschlüsselung |
| SNMP-v3-Privacy-Schlüssel | Die Passphrase für die Verschlüsselung. | Mit Verschlüsselung |
| SNMP-v3-Kontext | Nur für einen Agenten, der mehrere Geräte unter einer Adresse beantwortet, jedes in einem eigenen Kontext: `VF:128` eines logischen Brocade-Switches. | Nein |
:::

Auf dem Gerät eingegebene Anmeldedaten haben Vorrang vor einem daneben gewählten Anmeldedatenprofil, und der Standort des Geräts kann ebenfalls ein Standardprofil tragen. Anmeldedaten in einem Profil werden verschlüsselt gespeichert. Auf einem Gerät eingegebene Anmeldedaten werden ebenfalls verschlüsselt gespeichert und sind durch dieselben Leseberechtigungen geschützt.

## Viele Geräte auf einmal ändern

Ein Erkennungsscan im Netzwerk eines Kunden bringt Dutzende Geräte, die zu einem Standort gehören, eine Rolle teilen und von einem Hersteller stammen. Sie öffnen nicht jedes einzeln: Wählen Sie sie in der Liste **Geräte** aus, indem Sie Zeilen ankreuzen oder alle Geräte wählen, die zu den Filtern passen, und öffnen Sie **Massenaktionen**.

| Aktion | Was sie tut |
| --- | --- |
| **Standort festlegen** / **Standort entfernen** | Verschiebt jedes ausgewählte Gerät in den gewählten Standort, wo es zur Integrität des Standorts zählt; ein Gerät ohne eigene Sonde übernimmt die Standardsonde des Standorts. **Standort entfernen** nimmt die Geräte aus ihren Standorten. Ein Gerät, auf das eine Standortzuweisungsregel passt, kehrt bei seiner nächsten Abfrage zum Standort der Regel zurück; für Geräte, die die Erkennung immer wieder findet, legen Sie deshalb besser eine Regel unter **Netzwerk → Regeln → Standortzuweisungsregeln** an; der Dialog **Standort festlegen** verlinkt dorthin. |
| **Geräterolle festlegen** / **Geräterolle entfernen** | Gibt jedem ausgewählten Gerät eine Rolle, etwa den zwanzig Switches, die alle „Access Switch“ sind. Rollen sind die des Projekts, unter **Netzwerk → Einstellungen → Geräterollen**, wohin der Dialog verlinkt. **Geräterolle entfernen** ermittelt die Rolle jedes Geräts erneut aus seiner SNMP-Identität. |
| **Monitore erstellen** | Gibt jedem ausgewählten Gerät einen Monitor aus der gewählten Vorlage, wie es ein Import tut: Der Monitor einer Netzwerkgerät-Vorlage wertet die Abfragen des Geräts aus, und der Monitor einer Ping-, IP-, Port- oder NTP-Vorlage prüft die eigene Adresse des Geräts. Ein Gerät, das schon einen Monitor aus dieser Vorlage hat oder einen derselben Art, der dasselbe prüft, behält ihn und bekommt keinen zweiten. |
| **Hersteller-Vorlage anwenden** | Fügt jedem ausgewählten Gerät die Integritäts-OIDs und SNMP-Tabellen einer [Hersteller-Vorlage](#hersteller-integritätsvorlagen) hinzu. **Hersteller jedes Geräts erkennen**, die erste Auswahl im Dialog, wählt für jedes Gerät die eigene Vorlage anhand dessen, was sein SNMP-Walk meldet, sodass eine gemischte Auswahl überall die richtige bekommt; oder wählen Sie eine Vorlage für alle. |

Jede Aktion ist ein Dialog und ein Speichern für die ganze Auswahl, und jedes Gerät durchläuft dieselben Prüfungen wie eine Bearbeitung auf seiner eigenen Einstellungen-Seite: Berechtigungen, den Beschriftungs- und Eigentümerbereich Ihrer Rolle und die Grenzen dessen, was ein Gerät erfassen darf.

**Hersteller-Vorlage anwenden** zeigt vorher, was passieren wird: wie viele Geräte welche Vorlage bekommen und wie viele es unverändert lässt, und warum. Es ergänzt, was jedes Gerät bereits erfasst, und entfernt nichts, und ein Gerät, das schon alles aus der Vorlage hat, wird nicht erneut geschrieben. Es lässt ein monitorgestütztes Gerät unverändert (nichts fragt es ab), ein Gerät, das mit einer [OID-Erfassungsvorlage](#oid-erfassungsvorlagen) verknüpft ist (die Vorlage bestimmt, was es erfasst, fügen Sie die OIDs des Herstellers also dort hinzu), und beim Abgleichen ein Gerät, das noch nicht per SNMP abgefragt wurde oder dessen Hersteller keine Vorlage hat.

**Monitore erstellen** läuft auf dem Server, für bis zu 5.000 Geräte auf einmal, und das Schließen seines Dialogs hält den Lauf nicht an. Der Dialog zählt die Monitore mit, während jeder erstellt wird, schon vorhanden ist oder fehlschlägt, und **Stoppen** hält den Lauf nach dem Gerät an, das gerade seinen Monitor erhält. **Wiederholen** versucht nur die fehlgeschlagenen Geräte erneut, und ein erneuter Lauf für dieselben Geräte erstellt nichts doppelt. Ein Gerät, das seinen Status von einem an es gebundenen Monitor erhält, bekommt keinen Netzwerkgerät-Monitor, weil nichts es abfragt. Jeder Monitor zählt für Ihren Tarif: Ein Tarif ohne freien Platz verweigert den Start, und wenn er sich unterwegs füllt, werden die übrigen Geräte mit dem Grund als Geräte aufgeführt, denen kein Monitor gegeben wurde, damit Sie es erneut versuchen können, sobald wieder Platz ist.

Wenn eine Aktion fertig ist, listet sie, wie viele Geräte sich geändert haben, welche fehlgeschlagen sind und warum — ein Gerät, das Ihre Rolle nicht bearbeiten darf, eine Liste über ihrer Grenze — und welche sie nicht geändert hat und warum: ein Gerät, das schon in diesem Standort oder dieser Rolle ist, oder eines, das die Hersteller-Vorlage unverändert lässt.

Die übrigen Massenaktionen werden dort beschrieben, wo sie hingehören: **OID-Sammlungsvorlage festlegen** unter [OID-Erfassungsvorlagen](#oid-erfassungsvorlagen), **SNMP-Walk** unter [Viele Geräte auf einmal per Walk lesen](#viele-geräte-auf-einmal-per-walk-lesen), **Set SNMP Credential Profile**, **Switch to Probe Polling** und **Ping-Monitore erstellen** unter [Gesammelt](#gesammelt), und **Shorten Names to Hostname** unter [Wie erkannte Geräte benannt werden](#wie-erkannte-geräte-benannt-werden).

## Was eine Abfrage tatsächlich tut

Jede Abfrage eines sondenabgefragten Geräts ist ein Ping. Wenn das Gerät brauchbare SNMP-Anmeldedaten hat, führt die Sonde zusätzlich einen vollständigen SNMP-Walk aus. Beide laufen nebeneinander, und der Walk wartet nie auf den Ping, sodass SNMP-Geräte hinter einer ACL, die ICMP verwirft, trotzdem **Up** melden.

Die Sonde pingt die IPv4-Geräte, deren Abfragen gleichzeitig beginnen, aus einem einzigen `fping`-Prozess, mit den zwei Echos im Abstand von einer Sekunde, die `ping` jedem von ihnen schicken würde. Ein Gerät, das auf keines antwortet, wird noch einmal mit dem `ping` des Betriebssystems gepingt, das den Grund meldet. Geräte, die über einen Hostnamen oder eine IPv6-Adresse angegeben sind, und alle Geräte auf einer Sonde ohne `fping` werden mit `ping` gepingt, was die Sonde mehr CPU kostet.

Eine Sonde, die keine Pings senden kann, verbindet sich stattdessen mit dem TCP-Port `80` des Geräts. Ein Gerät, das die Verbindung annimmt oder ablehnt, ist **Up**, und eines, das dort früher geantwortet hat und nun schweigt, ist **Ausgefallen**. Das Schweigen eines Geräts, das dort nie geantwortet hat, besagt nichts, da niemand es angepingt hat: Mit SNMP-Zugangsdaten entscheidet der Walk allein, und ohne sie behält das Gerät den Status, den es hatte, seine Monitore werden nicht ausgewertet, und nach 15 Minuten erfahren es deren Besitzer. Umlaufzeit und Paketverlust werden ohne Pings nicht gemessen. Siehe [Was eine Sonde zum Pingen braucht](/docs/probe/custom-probe#was-eine-sonde-zum-pingen-braucht).

| Ergebnis | Nur angepingtes Gerät | Gerät mit SNMP-Anmeldedaten |
| --- | --- | --- |
| Status (Up oder Ausgefallen) | Aus dem Ping | Aus dem Ping oder dem Walk: Es genügt, wenn einer antwortet |
| Ping-Round-Trip-Zeit und Paketverlust | Als Gerätemetriken erfasst | Als Gerätemetriken erfasst |
| SNMP-Antwortzeit | — | Die Dauer des Walks, nie die des Pings |
| Schnittstellen, Nachbarn, Endpunkte | — | Aus einem erfolgreichen Walk |
| Systemidentität, Hersteller, Modell, Seriennummer | — | Aus einem erfolgreichen Walk |
| Integritäts-OIDs und SNMP-Tabellen | — | Aus einem erfolgreichen Walk |

Brauchbare Anmeldedaten sind ein v1- oder v2c-Satz mit Community-String oder ein v3-Satz mit Benutzername, gefunden über die [Anmeldedatenkette](#snmp-anmeldedaten-und-anmeldedatenprofile). Ein leerer Satz wird übersprungen, ein Gerät wird also nie mit einer erratenen Standard-Community abgefragt.

Der Paketverlust nutzt die Reihe des [Ping-Monitors](/docs/monitor/ping-monitor), er liest sich also im ganzen Produkt gleich. Die Round-Trip-Zeit hat eine eigene Reihe, `oneuptime.monitor.ping.round.trip.time`, weil bei einem Netzwerkgerät die einfache Antwortzeit die des SNMP-Walks ist. Die **Metriken**-Seite des Geräts zeigt die Schnittstellenauslastung und die Integritäts-OIDs; die Round-Trip-Zeit der letzten Stunde zeigt die Seitenleiste des Geräts auf der Karte.

### Geräte nach Standort in Diagrammen

Jede Metrik eines Geräts, auch die seiner Ports, seiner OIDs und seiner SNMP-Tabellen, trägt diese Attribute:

| Attribut | Was es nennt |
| --- | --- |
| `networkDeviceId`, `deviceName` | Das Gerät |
| `probeId` | Die Sonde, die es abgefragt hat |
| `siteId`, `siteName` | Den [Standort](/docs/monitor/network-sites), an dem sich das Gerät befindet |
| `siteCode` | Den Code dieses Standorts, wenn er einen hat |

So kann ein einziges Diagramm Ihre Standorte vergleichen, und ein später hinzugefügter Standort kommt von selbst dazu. Wählen Sie `siteName` unter **Gruppieren nach** im [Metrik-Explorer](/docs/telemetry/metrics-explorer) oder im Diagramm eines Dashboards, oder schreiben Sie es in [PromQL](/docs/telemetry/promql):

```text title="PromQL"
# Average round-trip time of each site's devices
avg by (siteName) (oneuptime_monitor_ping_round_trip_time)
```

Ein Gerät, das Sie verschieben, zählt ab seiner nächsten Abfrage zum neuen Standort, und ein Standort, den Sie umbenennen, läuft als neue Linie unter seinem neuen Namen weiter. `siteId` bleibt gleich: Filtern Sie danach, wo sich ein Name ändern kann. Ein Gerät ohne Standort hat keines der drei.

### „SNMP schlägt fehl“ ist nicht „Ausgefallen“

Ein Gerät, das auf Ping antwortet, dessen Walk aber fehlschlägt, ist **Up** und markiert mit **SNMP schlägt fehl**, und beide Hälften zählen:

- Es ist erreichbar, weil unter dieser Adresse etwas antwortet. Es rot zu färben, würde ein einwandfrei laufendes Gerät in Ihre Vorfallzahl bringen.
- SNMP schlägt fehl, weil seine Schnittstellen, sein Inventar und seine Integritäts-OIDs nicht mehr aktualisiert werden, fast immer wegen der Anmeldedaten, eines abgeschalteten SNMP-Agenten oder einer ACL. Nichts anderes auf der Seite würde Ihnen sagen, dass die Zahlen eingefroren sind.

Ein Gerät, bei dem Ping und Walk beide fehlschlagen, ist schlicht **Ausgefallen**, die Markierung steht also immer nur neben einem grünen Status.

Monitore unterscheiden die beiden auf dieselbe Weise. **Gerät ist erreichbar (ICMP)** beurteilt den Ping der Abfrage für sich allein, und ein neuer Netzwerkgerät-Monitor löst eine Warnung statt eines Vorfalls aus und bleibt online, wenn SNMP auf einem Gerät fehlschlägt, das auf Ping antwortet: siehe [Die Kriterien eines neuen Monitors](#die-kriterien-eines-neuen-monitors).

### Den Status eines Geräts lesen

Jede Stelle, die ein Gerät zeigt — die Geräteliste, die Geräte-Seite eines Standorts, die Übersicht, die Karte —, verwendet dieselben drei Urteile und dieselben Zusätze daneben.

| Urteil | Bedeutet |
| --- | --- |
| **Up** | Die letzte Abfrage (Ping oder SNMP) oder der gebundene Monitor hat das Gerät erreicht. |
| **Ausgefallen** | Die letzte Abfrage (Ping oder SNMP) oder der gebundene Monitor konnte das Gerät nicht erreichen. |
| **Ausstehend** | Kein Urteil: nie abgefragt, Abfrage ausgeschaltet, keine Sonde zugewiesen, kein Monitor gebunden, oder der gebundene Monitor ist ausgeschaltet oder archiviert. |

| Zusatz | Erscheint, wenn | Was zu tun ist |
| --- | --- | --- |
| **Veraltet** | Seit deutlich mehr als dem Intervall des Geräts keine Abfrage versucht wurde. | Prüfen Sie, ob die Sonde des Geräts online ist und mit ihrer Flotte Schritt hält. Solange seine Sonde im Rückstand ist, behalten die Monitore des Geräts ihren Status, bis seine Abfrage kommt. |
| **Abfrage aus** | Die Abfrage des Geräts ist ausgeschaltet, daher prüft es nichts: Es hat keinen Status, und sein Standort lässt es außen vor. | Schalten Sie **Abfrage aktiviert** wieder ein; nach seiner nächsten Abfrage hat das Gerät wieder einen Status. |
| **Keine Sonde** | Das Gerät wird von einer Sonde abgefragt, hat aber keine. | Weisen Sie eine Sonde zu, die es erreicht; bis dahin fragt nichts es ab. |
| **Kein Monitor** | Das Gerät nutzt die [Überschreibung mit gebundenem Monitor](#die-überschreibung-mit-gebundenem-monitor), und nichts ist gebunden. | Binden Sie einen Monitor oder stellen Sie es wieder auf Sondenabfrage um. |
| **SNMP schlägt fehl** | Per Ping erreichbar, aber der letzte SNMP-Walk ist fehlgeschlagen. | Prüfen Sie die Anmeldedaten, den SNMP-Agenten oder eine ACL. |
| **Überwachung aus** | Die Überwachung des gebundenen Monitors ist ausgeschaltet, daher zeigt das Gerät **Ausstehend** statt des Status, bei dem der Monitor stehen blieb. | Schalten Sie die Überwachung des Monitors wieder ein, oder binden Sie einen anderen Monitor. |
| **Monitor archiviert** | Der gebundene Monitor ist archiviert, daher zeigt das Gerät **Ausstehend** statt des Status, bei dem der Monitor stehen blieb. | Heben Sie die Archivierung des Monitors auf, oder binden Sie einen anderen Monitor. |

Die Liste **Geräte** hat einen Filter **SNMP** mit drei Werten: **OK** (der letzte Walk war erfolgreich), **Fehlerhaft** (der letzte Walk ist fehlgeschlagen) und **Nicht konfiguriert** (nur angepingt, keine Anmeldedaten oder nie abgefragt). „Bei welchen Geräten funktionieren die Anmeldedaten nicht mehr“ ist damit ein Klick. Die Spalte **Schnittstellen (aktiv / ausgefallen)** der Liste zeigt **Kein SNMP** statt `0 / 0` für ein Gerät, das angepingt und nie abgefragt wird: Null funktionierende Ports wären eine andere Aussage, und eine falsche. Sie zeigt **Nicht gelesen**, wenn **Schnittstellen abfragen** ausgeschaltet ist, und einen Strich, wenn niemand das Gerät abfragt.

## SNMP-Anmeldedaten und Anmeldedatenprofile

Ein Gerät wird mit dem ersten brauchbaren Satz von Anmeldedaten abgefragt, der in dieser Reihenfolge gefunden wird, und die Suche endet beim ersten Treffer:

```mermaid title="Welche Anmeldedaten ein Walk verwendet"
flowchart TB
    Own{"Anmeldedaten<br/>auf dem Gerät<br/>eingegeben?"}
    Profile{"Ein Anmeldedatenprofil<br/>auf dem Gerät?"}
    Site{"Ein Standardprofil<br/>an seinem Standort?"}
    WalkOwn["Mit den eigenen<br/>des Geräts abfragen"]
    WalkProfile["Mit diesem<br/>Profil abfragen"]
    WalkSite["Mit dem Profil des<br/>Standorts abfragen"]
    PingOnly["Nur Ping"]
    Own --->|"Ja"| WalkOwn
    Own -->|"Nein"| Profile
    Profile --->|"Ja"| WalkProfile
    Profile -->|"Nein"| Site
    Site --->|"Ja"| WalkSite
    Site -->|"Nein"| PingOnly
```

Der Standort-Schritt liest den eigenen Standort des Geräts und nicht weiter: Ein Gerät in einer Einheit übernimmt kein Profil, das an der Region darüber festgelegt ist. Die Standardsonde eines Standorts reicht dagegen den Baum hinunter, weil eine Sonde einmal auf das Gerät kopiert wird, während Anmeldedaten bei jeder Abfrage neu gelesen werden; [Netzwerkstandorte](/docs/monitor/network-sites#überwachungsstandards) beschreibt die Details.

Der **SNMP-Port** gehört zum Gerät, nicht zu seinen Anmeldedaten, und gilt daher, mit welchen davon das Gerät auch abgefragt wird. Ein Gerät, dessen Port auf 161 steht, wird auf dem Port des Profils abgefragt, aus dem seine Anmeldedaten stammen, und ohne Profil auf 161. Welcher Port das ist, steht auf seiner Seite **Einstellungen**.

### Die Seite SNMP-Anmeldedaten

**Netzwerk → Einstellungen → SNMP-Anmeldedaten** enthält die Anmeldedatenprofile des Projekts. Ein Profil ist ein benannter Satz — ein v1- oder v2c-Community-String oder ein v3-Benutzer mit Sicherheitsstufe, Protokollen und Schlüsseln —, auf den beliebig viele Geräte und Standorte verweisen. Nichts wird auf die Geräte kopiert, das Rotieren eines Community-Strings ist also eine Bearbeitung hier, und jedes Gerät, das das Profil nutzt, übernimmt den neuen Wert bei seiner nächsten Abfrage.

Geheimnisse in einem Profil werden verschlüsselt gespeichert, und nur Rollen, die die eigenen Anmeldedaten eines Geräts lesen dürfen, dürfen sie lesen. Ein Gerät oder Standort, das sein Profil anzeigt, zeigt dessen Namen und Version, nie seine Geheimnisse.

Ein Profil, auf das noch ein Gerät oder Standort verweist, kann nicht gelöscht werden: Das Löschen wird mit einer Zählung dessen abgelehnt, was im Weg ist. Verschieben Sie diese Geräte und Standorte auf ein anderes Profil oder entfernen Sie das Profil bei ihnen, und löschen Sie es dann.

### Ein Gerät wieder zu einem nur angepingten Gerät machen

Auf der **Einstellungen**-Seite des Geräts hat **Einstellungen bearbeiten** im Schritt **SNMP-Anmeldedaten** ein Kontrollkästchen **Nur Ping — die eigenen SNMP-Anmeldedaten dieses Geräts entfernen**. Es entfernt beim Speichern den eigenen Community-String und den v3-Benutzernamen des Geräts. Es gibt dieses Kästchen, weil das Leeren des richtigen Felds nicht offensichtlich ist: Ein v3-Gerät bleibt abfragbar, solange sein Benutzername besteht, was immer Sie sonst leeren.

Das Entfernen der eigenen Anmeldedaten des Geräts entfernt kein Profil. Wenn das Gerät oder sein Standort noch eines nennt, wird das Gerät weiter damit abgefragt; entfernen Sie auch das Profil, damit das Gerät nur angepingt wird.

### Gesammelt

Wählen Sie Geräte in der Liste **Geräte** aus und verwenden Sie:

- **Set SNMP Credential Profile** / **Clear SNMP Credential Profile**: ein Profil einer Auswahl zuweisen oder es wieder entfernen.
- **Switch to Probe Polling**: für Geräte mit der Überschreibung mit gebundenem Monitor. Wählen Sie eine Sonde, und jedes ausgewählte Gerät wird ab dann nach seinem Zeitplan angepingt und abgefragt, sobald es Anmeldedaten hat. Ein bereits gebundener Monitor bleibt gebunden; der Status des Geräts kommt jetzt von der Sonde.
- **Ping-Monitore erstellen**: für Geräte mit der Überschreibung mit gebundenem Monitor; legt auf dem Hostnamen jedes Geräts einen Ping-Monitor an und bindet ihn, sodass das Gerät Up oder Ausgefallen anzeigt.

Die Seite **Geräte** zeigt ein Banner, wenn das Projekt Geräte mit der Überschreibung mit gebundenem Monitor ohne gebundenen Monitor hat — Geräte, die nichts abfragt und über die nichts berichtet —, und verlinkt auf die Auswahl, die sie behebt.

### SNMPv3-Kontexte

Ein Agent kann mehrere Geräte unter einer Adresse beantworten, jedes in einem eigenen SNMPv3-Kontext: Ein Brocade-Chassis mit Virtual Fabrics beantwortet jeden logischen Switch im Kontext `VF:` und seiner Fabric-ID. Fügen Sie pro logischem Switch ein Gerät unter dieser Adresse mit SNMP v3 hinzu und setzen Sie für jedes den **SNMP-v3-Kontext** auf seiner Seite **Einstellungen**; ein Gerät ohne Kontext wird im Standardkontext des Agenten abgefragt. Der Kontext gehört zum Gerät, nicht zu seinen Zugangsdaten, und gilt daher mit jedem Zugangsdaten-Profil, das das Gerät verwendet. Dasselbe gilt für seinen **SNMP-Port**, sofern dieser nicht auf 161 steht.

Eine Sonde von vor den SNMPv3-Kontexten würde stattdessen den Standardkontext abfragen, daher pingt sie ein solches Gerät nur, bis sie aktualisiert ist. Auch jeder SNMPv3-Trap nennt seinen Kontext und wird nur auf dem Gerät ausgelöst, das in diesem Kontext abgefragt wird; ein Trap in einem Kontext, in dem kein Gerät abgefragt wird, wird als nicht zugeordnet protokolliert.

## Überwachungsstandards des Standorts

Ein [Netzwerkstandort](/docs/monitor/network-sites#überwachungsstandards) trägt zwei Standards für die Geräte darin. Seine **Standardsonde** wird auf ein Gerät kopiert, das ohne eigene Sonde im Standort angelegt oder dorthin verschoben wird. Sein **Standard-SNMP-Anmeldedatenprofil** wird bei jeder Abfrage eines Geräts im Standort gelesen, das keine eigenen Anmeldedaten hat. Legen Sie beide an einem Standort fest, und ein Gerät dort lässt sich allein mit seiner Adresse hinzufügen und wird ab der ersten Abfrage angepingt und abgefragt. Die Anleitung zu Standorten sagt, wie weit jeder Standard den Standortbaum hinunterreicht.

## Die Überschreibung mit gebundenem Monitor

Manche Geräte kann keine Sonde erreichen oder sinnvoll anpingen: ein Gerät hinter einer NAT, eine Appliance, deren Integrität eine HTTP-Prüfung besser beurteilt, ein Dienst, dessen eigentliches Signal eine Port-Prüfung ist. Für diese hat **Einstellungen bearbeiten** auf der **Einstellungen**-Seite des Geräts eine **Überwachungsmethode**:

| Methode | Bedeutung |
| --- | --- |
| **Sonde** | Der Standard. Von der zugewiesenen Sonde nach ihrem Zeitplan angepingt und per SNMP abgefragt, wenn es Anmeldedaten hat. |
| **Gebundener Monitor** | Der Status eines vorhandenen Monitors ist der Status dieses Geräts. |

Das Umstellen eines Geräts auf **Gebundener Monitor** beendet seine Abfrage. Sonde, Intervall und Abfrageschalter verschwinden aus der Karte **Abfrage & Datenerfassung**, die alten Abfrageergebnisse des Geräts werden gelöscht, und sein Status kommt von dem Monitor, den Sie binden. Das Binden ist optional: Bis dahin zeigt das Gerät **Ausstehend**, markiert mit **Kein Monitor**.

Das Zurückstellen auf **Sonde** stellt die Abfrage wieder her und fragt nach einer Sonde. Ein gebundener Monitor bleibt gebunden und warnt weiter; er bestimmt nur nicht mehr den Status des Geräts.

Die meisten Geräte brauchen das nicht. Jedes sondenabgefragte Gerät hat bereits einen Erreichbarkeitsstatus, Sie müssen also keinen Ping-Monitor binden, um einen zu bekommen; binden Sie einen Monitor, wenn Sie dessen Vorfälle wollen.

## Abfrage & Datenerfassung

Die Abfrage befindet sich auf der **Einstellungen**-Seite des Geräts, in der Karte **Abfrage & Datenerfassung** (**Abfrage bearbeiten**). Die Standardwerte passen zu einem neuen Gerät, es braucht also keine Feinabstimmung:

| Einstellung | Beschreibung | Standard |
| --- | --- | --- |
| Sonde | Die Sonde, die das Gerät abfragt. | Beim Hinzufügen des Geräts festgelegt |
| Abfrage aktiviert | Die Sonde fragt das Gerät nach dem Zeitplan unten ab. Schalten Sie sie aus, um die Abfrage anzuhalten, ohne das Gerät zu löschen. Solange sie aus ist, hat das Gerät keinen Status, und sein Standort lässt es außen vor. | An |
| Abfrageintervall (Minuten) | Wie oft die Sonde das Gerät abfragt. Mindestens 1 Minute. | 5 |
| Schnittstellen abfragen | Bei jeder Abfrage die Schnittstellentabellen (IF-MIB) abfragen: Status, Bandbreite, Auslastung und Fehler jedes Ports, dazu die LLDP- und CDP-Nachbarn für die Karte. Solange es aus ist, hat das Gerät keine Schnittstellenzahlen. | An |
| Verbundene Endpunkte erfassen | Zusätzlich die ARP- und Bridge-Forwarding-Tabellen abfragen, um zu finden, was am Gerät angeschlossen ist: POS-Terminals, Drucker, Telefone, Laptops. Aus einer ARP-Tabelle ergänzt es außerdem die MAC-Adresse von Geräten, die unter diesen Adressen registriert sind. Kostet zusätzliche Walks pro Abfrage. | Aus |
| OID-Erfassungsvorlage | Eine gemeinsame, benannte OID-Liste, die das Gerät erfasst. Eine Änderung der Vorlage ändert jedes verknüpfte Gerät bei seiner nächsten Abfrage. | Keine |
| Gerätespezifische Integritäts-OIDs | Zusätzliche OIDs, die nur dieses Gerät erfasst, zusätzlich zu denen seiner Vorlage. | Keine |
| Integritätsvorlage des Herstellers automatisch anwenden | Wenn der Hersteller des Geräts erkannt ist und seine eigene OID-Liste leer ist, die Liste bei der nächsten Abfrage aus der Vorlage des Herstellers füllen. | Aus; an für Geräte, die die Erkennung importiert |
| Device-Specific SNMP Tables | Zusätzliche [SNMP-Tabellen](#snmp-tabellen), die nur dieses Gerät abfragt, zusätzlich zu denen seiner Vorlage. Eine Tabelle mit demselben Schlüssel wie eine Vorlagentabelle ersetzt diese auf diesem Gerät. | Keine |

Alles ab **Schnittstellen abfragen** abwärts braucht SNMP-Anmeldedaten: Auf einem nur angepingten Gerät bleiben diese Einstellungen gespeichert und haben keinen Walk, auf den sie wirken.

Eine Sonde fragt bis zu `PROBE_NETWORK_DEVICE_POLL_CONCURRENCY` Geräte gleichzeitig ab, standardmäßig 25, und fragt nach weiteren, sobald sie Platz hat, sodass jedes Gerät in seinem Intervall abgefragt wird, wie groß der Bestand auch ist. Die nächste Abfrage eines Geräts zählt ab einer halben Minute vor der letzten, sodass es fällig ist, wenn die Sonde so viele Minuten später fragt, zu welchem Zeitpunkt der Minute sie auch fragt. Wenn mehr Geräte fällig sind, als die Sonde abfragen kann, zeigt ihr **Status** **Im Rückstand**, und ihre Seite zeigt **Netzwerkgeräte-Abfragen**: [Eine Sonde ist im Rückstand](/docs/probe/custom-probe#eine-sonde-ist-im-rückstand) sagt, wie sie aufholt. Die Sonde fragt die Geräte, die am längsten gewartet haben, zuerst ab, und ein Gerät, das auf seine Reihe wartet, gilt nicht als offline: Seine Monitore behalten ihren Status, bis seine Abfrage kommt (siehe [Ein Gerät nach dem anderen](#ein-gerät-nach-dem-anderen)).

### Schnittstellen abfragen

Mit **Schnittstellen abfragen** an und gefundenen Anmeldedaten erfasst jede Abfrage für jede Schnittstelle den Betriebs- und den administrativen Status, die Bits ein- und ausgehend, die Auslastung und die Fehler. Derselbe Walk sammelt die LLDP- und CDP-Nachbarn für die Karte. Die Nachbarn sowie Modell, Seriennummer und Firmware aus ENTITY-MIB ändern sich nur, wenn jemand ein Kabel umsteckt oder Hardware tauscht. Deshalb liest die Sonde sie bei der ersten Abfrage eines Geräts, danach einmal pro Stunde und erneut bei der ersten Abfrage, nachdem das Gerät neu gestartet ist oder mit einem anderen Systemnamen, einer anderen Beschreibung oder einer anderen `sysObjectID` antwortet; die Abfragen dazwischen behalten, was sie zuletzt gelesen hat. Ein Gerät mit eingeschaltetem **Verbundene Endpunkte erfassen** liest seine Nachbarn bei jeder Abfrage.

Schalten Sie eine Schnittstelle auf der Seite **Schnittstellen** des Geräts stumm, etwa einen Laborport oder eine absichtlich getrennte Verbindung, und sie bleibt im Inventar, fällt aber aus Warnungen und Metriken heraus. Ein fehlgeschlagener Walk löscht das Gesammelte nie halb: Der letzte Schnittstellen-Schnappschuss bleibt, und das Gerät wird mit **SNMP schlägt fehl** markiert, damit ihn niemand für aktuell hält.

### Hersteller-Integritätsvorlagen

Im Editor **Integritäts-OIDs** wendet **Integritätsvorlage des Herstellers** einen vorgefertigten Satz OIDs für den Hersteller des Geräts an. Viele Vorlagen bringen auch [SNMP-Tabellen](#snmp-tabellen) mit, hinzugefügt über **Add a Vendor's Tables** im Editor **SNMP-Tabellen**.

| Hersteller-Vorlage | Integritäts-OIDs | SNMP-Tabellen |
| --- | --- | --- |
| Generic (Host Resources MIB) | CPU-Last, gesamter und verfügbarer RAM, Load Average | CPU-Kerne (eine Zeile pro Kern, wie auch immer die Plattform sie nummeriert) |
| Arista EOS | CPU-Last, Load Average, gesamter und verfügbarer RAM | — |
| Brocade Fabric OS (SAN switches) | Switch-Zustand, Firmware-Version, CPU, Speicher | Switch-Status, Sensoren (Temperatur, Lüfter, Netzteile), austauschbare Einheiten (FRUs) |
| Cambium Networks cnMatrix | CPU, RAM, Flash, Temperatur, Versorgungsspannung | Lüfter, PoE-Ports, redundantes Netzteil |
| Cambium Networks Enterprise Wi-Fi (cnPilot, XV, XE, XH) | CPU, freier Speicher, WLAN-Clients, cnMaestro-Verbindung | WLAN-Funkmodule (Band, Kanal, Breite, Sendeleistung, Clients, Grundrauschen, Airtime, Zustand), SSIDs |
| Cisco IOS / IOS-XE | CPU, belegter und freier Speicher, Temperatur, Lüfterzustand, Netzteilzustand | — |
| Cisco MDS 9000 (SAN switches) | CPU, Speicher | Netzteile, Module, Lüftereinschübe, VSANs |
| Dell Force10 / OS9 | CPU, Speicher | — |
| Extreme Networks EXOS / Switch Engine | CPU, Temperatur, Übertemperaturalarm, Stromzustand | Netzteile, Lüfter, Speicher pro Steckplatz, Stack-Mitglieder |
| Extreme Networks Fabric Engine / VOSS | vIST-Sitzung, Anzahl der I-SIDs | Fabric-Nachbarschaften (IS-IS), nach Nachbar benannt, CPU und Speicher pro Steckplatz, Temperatursensoren, Lüfter, Netzteile |
| Extreme Networks IQ Engine (HiveOS) Access Points | CPU, Speicher, WLAN-Clients, Temperatur | WLAN-Funkmodule (Kanal, Sendeleistung, Grundrauschen), SSIDs |
| Extreme Networks Wireless Controller (XIQ-C, ExtremeWireless) | Access Points, aktive Access Points, WLAN-Clients | Access Points (Zustand, Clients, Adresse, Software), WLAN-Funkmodule (Band, Kanal, Breite, Grundrauschen, belegte Airtime), WLANs (SSID, Clients) |
| Fortinet FortiGate | CPU, Speicher, Festplatte | — |
| HPE / Aruba ProCurve | CPU, gesamter und freier Speicher | — |
| HPE Aruba Instant (AOS 8) | Clustername, Firmware-Version, Conductor | Access Points (Status, Modell, CPU, Speicher), WLAN-Funkmodule nach Access Point benannt (Kanal, Sendeleistung, Grundrauschen, Auslastung, Clients, Zustand), SSIDs (Clients) |
| HPE Aruba Mobility Controller (AOS 8) | Access Points, WLAN-Clients, Controller-Rolle | Access Points (Status, Modell, AP-Gruppe), WLAN-Funkmodule nach Access Point benannt (Band, Kanal, Sendeleistung, Auslastung, Clients, Modus), SSIDs (Clients, Access Points aktiv und ausgefallen), Prozessoren, Speicher |
| Huawei VRP | CPU, Speicher, Temperatur | — |
| Juniper Junos | CPU, Speicherpuffer, Temperatur | — |
| MikroTik RouterOS | CPU-Last, Temperatur, Spannung | — |
| Palo Alto PAN-OS | Management-CPU, Sitzungsauslastung, aktive Sitzungen | — |
| Sophos Firewall (SFOS / XGS) | Speicher, Festplatte, Swap, HA-Zustand und Partnerzustand, IPsec-Dienst, CPU-Temperatur (SFOS v22 und neuer) | IPsec-Tunnel (Status braucht SFOS v20 und neuer), CPU-Kerne |
| TP-Link Omada Access Points (EAP) | WLAN-Clients | — |
| Ubiquiti EdgeOS / EdgeSwitch / UniFi Switches | CPU-Last, gesamter und verfügbarer RAM | — |
| Ubiquiti UniFi Access Points | Isoliert-Zustand, Load Average, gesamter und verfügbarer RAM | WLAN-Funkmodule (Band, Airtime), SSIDs (Band, Kanal, Clients, Sendeleistung, Verbindungsqualität), CPU-Kerne |

Die OIDs der Vorlage werden in die eigene Liste des Geräts kopiert, wo Sie sie kürzen oder ergänzen können. Nachdem der erste Walk den Hersteller erkannt hat, bietet die Übersicht des Geräts die passende Vorlage an, solange sie etwas hinzufügen würde, und **Integritätsprüfungen hinzufügen** fügt sie mit einem Klick hinzu. Der Abgleich liest die `sysObjectID` des Geräts und seine `sysDescr` dort, wo eine Enterprise-Nummer zwei Betriebssysteme beherbergt: Extreme Fabric Engine auf universeller Hardware meldet dieselbe Enterprise-Nummer (1916) wie EXOS, und nur seine Beschreibung (`…-FabricEngine (9.0.4.0)`) unterscheidet sie. UniFi-Access-Points werden auf dieselbe Weise von den Routern von Ubiquiti unterschieden (`U6-Pro 6.6.50.15098`), auch wenn ältere Firmware mit dem Net-SNMP-Zweig antwortet, und IQ-Engine-Access-Points von den Aerohive-Switches, die ihren Zweig teilen (`AP230, HiveOS 8.2r1`).

Geräte mit **Integritätsvorlage des Herstellers automatisch anwenden** an erhalten die OIDs und Tabellen der Vorlage bei ihrer ersten Abfrage: Geräte, die eine Regel für den automatischen Import hereinbringt, und Geräte, die aus **Ergebnisse prüfen** mit eingeschaltetem Vorlagenschalter importiert werden, der an ist, solange Sie ihn nicht ausschalten. Um vielen Geräten auf einmal ihre Vorlage zu geben, etwa einer erkannten Flotte, die älter ist als der Schalter, wählen Sie sie in der Liste **Geräte** aus und verwenden **Hersteller-Vorlage anwenden** (siehe [Viele Geräte auf einmal ändern](#viele-geräte-auf-einmal-ändern)).

Das Anwenden einer Hersteller-Vorlage ist eine einmalige Kopie, Änderungen der Vorlage werden also nicht weitergegeben. Für mehr als ein einzelnes Gerät verwenden Sie stattdessen eine **OID-Erfassungsvorlage**; die Hersteller-Vorlagen werden beim Anlegen einer solchen als Ausgangspunkt angeboten.

### OID-Erfassungsvorlagen

Eine **OID-Erfassungsvorlage** (**Netzwerk → Einstellungen → OID-Erfassungsvorlagen**) ist eine benannte OID-Liste, meist nach einem Gerätetyp benannt, etwa „Cisco Catalyst 9300“, mit der beliebig viele Geräte verknüpft sind. Die Verknüpfung ist live, keine Kopie: Die OID-Liste eines Geräts wird bei jeder Abfrage zusammengestellt, eine Änderung der Vorlage ändert also, was jedes verknüpfte Gerät bei seiner nächsten Abfrage erfasst, ohne Synchronisierungsschritt.

Prüfen Sie, bevor Sie eine anlegen, ob Sie sie brauchen. Bits ein- und ausgehend pro Port, Betriebsstatus, Auslastung und Fehler pro Sekunde werden bei jeder Abfrage für jeden Port ohne jede OID erfasst (siehe [Schnittstellen abfragen](#schnittstellen-abfragen)), und für sie kann bereits pro Port gewarnt werden. Vorlagen sind für das, was nicht pro Port ist: CPU, Speicher, Temperatur, Lüfter, Netzteile, BGP-Peers.

Für den Umstieg von Zabbix:

| Zabbix | OneUptime |
| --- | --- |
| Template | OID-Erfassungsvorlage |
| Item | Eine OID auf dieser Vorlage |
| Discovery-Regel „Network interfaces by SNMP“ mit Item-Prototypen | Eingebaut und für die Schnittstellenzähler immer aktiv: nichts zu schreiben |
| Trigger | Monitor-Kriterien |
| Trigger-Prototyp, einer pro erkannter Schnittstelle | Ein Kriterium mit **Schnittstelle** auf `*`, das sich pro Port auffächert |
| Discovery-Regel über eine andere SNMP-Tabelle (Tunnel, Funkmodule, Lüfter) mit Item-Prototypen | Eine [SNMP-Tabelle](#snmp-tabellen) auf der Vorlage |
| Trigger-Prototyp auf einer solchen Tabelle | Ein Kriterium SNMP Table Value oder SNMP Table Row Is Unhealthy mit **Row** auf `*` |
| Host-Gruppe | Beschriftungen |
| Aktion „Link template on host discovery“ | Die **OID-Erfassungsvorlage** einer Regel für automatischen Import |
| Aktion auf einer Host-Gruppe („bei jedem Switch warnen“) | Eine [Warnungsrichtlinie](#warnungsrichtlinien) |

Eine OID auf einer Vorlage wird so erfasst, wie sie geschrieben ist, eine OID, die eine Zeile einer Tabelle nennt (`…ifSpeed.3`), erfasst also nur diese Zeile, egal was am Tag der Abfrage auf Index 3 steht. Alles, was eine Liste ist — Tunnel, Funkmodule, Lüfter, Nachbarn —, gehört in eine [SNMP-Tabelle](#snmp-tabellen), die jede Zeile abfragt und Zeilen folgt, wenn sie kommen und gehen. Schnittstellendaten pro Port brauchen keines von beiden: Der Schnittstellen-Walk erfasst Betriebsstatus, Bits ein- und ausgehend pro Sekunde, Auslastung und eine kombinierte Fehlerrate pro Sekunde als Reihen. Fehler pro Richtung, Verwerfungen, administrativer Status und Verbindungsgeschwindigkeit landen im Schnittstelleninventar des Geräts, sind aber keine Reihen, und für sie kann nicht gewarnt werden.

Es gibt drei Wege, Geräte zu verknüpfen, und bei einer Flotte, die die Erkennung laufend findet, zählt der dritte am meisten:

- Ein Gerät nach dem anderen, in der Karte **Abfrage & Datenerfassung** des Geräts.
- Gesammelt, indem Sie Geräte in der Liste **Geräte** auswählen und **OID-Sammlungsvorlage festlegen** verwenden. Die Spalte **Vorlage** der Liste zeigt, welche Geräte womit verknüpft sind.
- Automatisch, indem Sie an einer Regel für den automatischen Import eine OID-Erfassungsvorlage festlegen, sodass jedes Gerät, das ein Scan importiert, im Moment seiner Anlage verknüpft wird.

Ein Gerät erfasst zuerst die OIDs seiner Vorlage, dann seine eigenen **Gerätespezifische Integritäts-OIDs**. Nennen beide dieselbe OID, wird sie einmal erfasst, wobei Name und Beschreibung des Geräts gewinnen, und Vorlageneinträge behalten ihren Platz, sodass gerätespezifische Ergänzungen sie nie verdrängen.

| Grenze | Wert |
| --- | --- |
| Integritäts-OIDs, die ein Gerät abfragt | 200 |
| OIDs auf einer Vorlage | 150 |
| Eigene OIDs eines verknüpften Geräts | 50 |
| Eigene OIDs eines nicht verknüpften Geräts | 200 |

Die Grenzen addieren sich, ein verknüpftes Gerät kann also nie mehr als 200 OIDs abfragen. Ein Überschreiten ist ein Validierungsfehler beim Speichern, nie ein stilles Abschneiden bei der Abfrage, und das Verknüpfen eines Geräts, das schon mehr als 50 eigene hat, wird mit einer Meldung abgelehnt, wie viele zu entfernen sind.

Eine Vorlage, mit der noch Geräte verknüpft sind, kann nicht gelöscht werden. Heben Sie zuerst die Verknüpfungen auf, etwa mit der Massenaktion **OID-Erfassungsvorlage entfernen**, damit ein Löschen nie stillschweigend die Erfassung einer ganzen Flotte beendet.

### Eigene OIDs

Fügen Sie beliebige OIDs hinzu, die bei jeder Abfrage erfasst werden sollen, auf einer Vorlage oder als gerätespezifische Ergänzungen:

| Feld | Beschreibung | Pflichtfeld |
| --- | --- | --- |
| OID | Die numerische OID, etwa 1.3.6.1.2.1.1.1.0. | Ja |
| Name | Ein sprechender Name für die OID, etwa sysDescr. | Nein |
| Beschreibung | Wofür die OID steht. | Nein |

Die erfassten Werte erscheinen als Diagramme auf der **Metriken**-Seite des Geräts, und die Kriterien **SNMP-OID-Wert**, **SNMP-OID existiert** und **SNMP-OID-Rate (pro Sekunde)** warnen dafür. Ein Zähler (Counter32 oder Counter64) wächst nur, warnen Sie also darauf, wie schnell er seit der vorigen Abfrage gewachsen ist. Die OID-Auswahl dieser Kriterien listet die OIDs, die das gewählte Gerät erfasst, die seiner Vorlage und seine eigenen, Sie müssen also nichts eintippen.

Lange OID-Listen werden auf mehrere SNMP-GET-Anfragen verteilt, sodass jede in ein UDP-Datagramm passt. Wenn Sie Ihre OID-Listen kurz gehalten haben, weil eine ältere Version ein Gerät, das mit `tooBig` antwortete, als offline meldete, ist das nicht mehr nötig.

### OIDs mit einem SNMP-Walk finden

Die Seite **SNMP-Walk** eines Geräts, unter **Mehr** in seinem Menü, listet jede OID, auf die das Gerät antwortet, mit Typ, Wert und, wo OneUptime die MIB kennt, ihrem Namen. Es ist das `snmpwalk`, das Sie sonst im Netzwerk der Sonde ausführen würden, ausgeführt von der eigenen Sonde des Geräts mit den Anmeldedaten, die OneUptime für das Gerät hinterlegt hat und die nie Ihren Browser erreichen.

Geben Sie unter **Start-OID** eine numerische OID ein, oder klicken Sie auf einen der Startpunkte darunter: **Alles**, **System**, **Schnittstellen**, **Host-Ressourcen** oder **Herstellerspezifisch**. Klicken Sie dann auf **Walk starten**. Die Sonde übernimmt den Walk innerhalb von zehn Sekunden und stellt eine Anfrage nach der anderen, höchstens 1.000 OIDs in höchstens 45 Sekunden, sodass ein Walk das Gerät nie überflutet. Gibt es mehr zu lesen, liest **Walk fortsetzen** die nächsten 1.000 ab der Stelle, an der er aufgehört hat. Auf einem Gerät läuft immer nur ein Walk zur Zeit, und seine Walks werden zwei Tage lang aufbewahrt.

Jede Zeile sagt, wo ihre OID bekannt ist: als Wert, den eine Hersteller-Integritätsvorlage erfasst, als Spalte der SNMP-Tabelle einer Herstellervorlage, als Zähler, den der Schnittstellen-Walk bereits für jeden Port als Diagramm zeigt, oder als OID unter der MIB ihres Herstellers. Aus einer Zeile heraus:

- **Erfassen** fügt die OID den **Gerätespezifische Integritäts-OIDs** des Geräts hinzu: Ab der nächsten Abfrage erfasst jede Abfrage sie, und die Seite **Metriken** des Geräts zeigt sie als Diagramm. Bei einem Gerät, das mit einer OID-Erfassungsvorlage verknüpft ist, kann das Menü der Zeile sie stattdessen der Vorlage hinzufügen, für jedes Gerät, das sie nutzt.
- **Warnung einrichten** erscheint, sobald die OID erfasst wird, und öffnet einen neuen Netzwerkgerät-Monitor für das Gerät mit einem Kriterium für die OID. Ein Zähler beginnt mit **SNMP-OID-Rate (pro Sekunde)** und ein Messwert mit **SNMP-OID-Wert**, jeweils oberhalb eines Schwellenwerts, den Sie festlegen; eine Betriebszeit warnt unter zehn Minuten (das Gerät wurde neu gestartet), alles andere, wenn es sich gegenüber dem gelesenen Wert ändert.
- **OID kopieren**, im Menü der Zeile, kopiert die OID.

**Herunterladen**, neben der Zusammenfassung des Walks, speichert, was der Walk gelesen hat, als Datei: **snmpwalk-Text (.txt)**, eine OID pro Zeile, so wie `snmpwalk -On` sie ausgibt, was jedes SNMP-Werkzeug und jeder Hersteller-Support liest, oder **CSV-Tabelle (.csv)** mit Name, MIB, Typ und Wert jeder OID. Die Datei enthält jede OID, die der Walk gelesen hat, fortgesetzte Walks eingeschlossen, unabhängig davon, was der Filter zeigt, und ist nach dem Gerät, dem Teilbaum und dem Zeitpunkt des Speicherns benannt. Wer den letzten Walk des Geräts lesen kann, kann ihn herunterladen.

Ein fehlgeschlagener Walk sagt, warum, und was zu prüfen ist: ein Gerät, das nicht antwortet (SNMP aus, UDP 161 blockiert oder, bei v1 und v2c, eine falsche Community-Zeichenfolge, die ein Agent kommentarlos ignoriert), ein SNMPv3-Benutzer, -Passwort oder -Protokoll, das das Gerät abgelehnt hat, oder ein Teil des Baums, den die SNMP-Ansicht der Anmeldedaten auslässt. Ein Walk, der unterwegs stoppt, behält, was er gelesen hat. Für einen Walk braucht es die Berechtigung **Create Network Device Diagnostic** und eine Sonde, die neu genug für SNMP-Walks ist: Bei einer älteren bittet die Seite Sie, sie zu aktualisieren.

### Viele Geräte auf einmal per Walk lesen

Wenn ein Wert für eine ganze Flotte zählt, etwa die CPU jedes Routers oder die Temperatur jedes Switches an einem Standort, lesen Sie die Geräte gemeinsam per Walk, statt eine Geräteseite nach der anderen zu öffnen. Wählen Sie sie in der Liste **Geräte** aus, indem Sie Zeilen ankreuzen oder alle Geräte wählen, die zu den Filtern passen, und nutzen Sie **SNMP-Walk** unter **Massenaktionen**. Oder klicken Sie im Menü einer OID auf der eigenen Seite **SNMP-Walk** eines Geräts auf **Mit anderen Geräten vergleichen**: Die Seite öffnet sich mit diesem Gerät in der Auswahl und dieser OID als Start-OID, und Sie fügen die übrigen hinzu. Die Seite finden Sie auch unter **Netzwerk → Erweitert → SNMP-Walk**, wo Sie Geräte einzeln oder alle Geräte mit einer Beschriftung auswählen.

Jedes Gerät wird so per Walk gelesen, wie seine eigene Seite es tut: von seiner eigenen Sonde, mit den SNMP-Anmeldedaten, die OneUptime für das Gerät hinterlegt hat (v1, v2c oder v3, aus dem Gerät selbst, seinem Anmeldedatenprofil oder seinem Standort), höchstens 1.000 OIDs pro Gerät. Bis zu 50 Geräte werden auf einmal per Walk gelesen. Beginnen Sie bei einer einzelnen OID, um diesen Wert auf jedem Gerät zu prüfen, oder bei einem Teilbaum, um zu vergleichen, was die Geräte darunter bereitstellen. Die Antwort jedes Geräts erscheint, sobald sie eintrifft, und die Seite wartet bis zu fünf Minuten auf die langsamste Sonde.

Die Ergebnisse listen jede OID, auf die irgendein Gerät geantwortet hat, eine OID pro Zeile:

- **Beantwortet von** gibt an, wie viele der Geräte, deren Walk die OID erreicht hat, auf sie antworten, und klappt die Werte der einzelnen Geräte auf. Ein Gerät, dessen Walk vor der OID an seinem Limit gestoppt hat, wird nie als Gerät ohne sie gezählt.
- Ein Wert, der auf allen Geräten gleich ist, wird einmal gezeigt; Zahlen, die sich unterscheiden, als niedrigster und höchster Wert, und Text, der sich unterscheidet, als Anzahl der verschiedenen Werte.
- **Nur OIDs, auf die einige Geräte nicht antworten**, neben dem Filter, behält nur die OIDs, die einem Teil der Flotte fehlen.
- **Auf 12 Geräten erfassen** fügt die OID jedem Gerät hinzu, das auf sie antwortet und sie noch nicht erfasst, so wie **Erfassen** es auf einem Gerät tut: einmal pro Gerät, nie doppelt, und ein Gerät, das ablehnt, etwa weil seine Liste voll ist, wird mit dem Grund genannt, während die anderen weitermachen. Wenn diese Geräte mit einer OID-Erfassungsvorlage verknüpft sind, kann das Menü der Zeile die OID stattdessen der Vorlage hinzufügen, für jedes Gerät, das sie nutzt.

Über den Ergebnissen wird jedes Gerät, das nicht vollständig per Walk gelesen wurde, mit dem Grund aufgeführt und mit dem, was zu beheben ist: keine Sonde, keine SNMP-Anmeldedaten, abgelehnte Anmeldedaten, keine Antwort oder keine Meldung von seiner Sonde. Der Name eines Geräts öffnet seine eigene Seite **SNMP-Walk** mit diesem Walk, wo **Walk fortsetzen** weiterliest und **Warnung einrichten** einen neuen Monitor öffnet. **CSV herunterladen** speichert jede OID jedes Geräts in einer Datei, mit dem Namen des Geräts in der ersten Spalte. Die Adresse der Seite enthält die Geräte und die OID, sodass ein Neuladen oder ein geteilter Link denselben Walk öffnet, und die Walks werden zwei Tage lang aufbewahrt.

### SNMP-Tabellen

Manches, was ein Gerät weiß, ist eine Liste: eine Zeile pro IPsec-Tunnel, WLAN-Funkmodul, SSID, Fabric-Nachbar, Lüfter oder Netzteil. Eine SNMP-Tabelle ist durch ihre Spalten definiert, und jede Zeile wird bei jeder Abfrage abgefragt, ein Tunnel, der hinzukommt, umbenannt oder gelöscht wird, wird also verfolgt, ohne dass jemand etwas bearbeitet.

| Feld | Was es tut |
| --- | --- |
| Name und Schlüssel | Wie die Tabelle heißt. Der Schlüssel (Buchstaben, Ziffern und Unterstriche, aus dem Namen gebildet, wenn er leer bleibt) ist das, was Kriterien, Metriken und Vorlagenvariablen verwenden, eine Umbenennung der Tabelle bricht also nie eine Warnung. |
| Art | Was die Zeilen sind: VPN-Tunnel, WLAN-Access-Points, WLAN-Funkmodule, WLAN-SSIDs, Routing-Nachbarn, Hardware oder generisch. Die WLAN-Arten speisen die [WLAN-Seite](#der-wlan-tab) des Geräts. |
| Spalten | Die Spalten-OIDs, die erfasst werden (die OID des Tabelleneintrags plus die Spaltennummer, etwa `1.3.6.1.4.1.2604.5.1.6.1.1.1.1.9` für den Status eines Sophos-Tunnels), jede mit einem Namen und optional einer Einheit, einer Rolle (Status, Band, Kanal, Kanalbreite, Sendeleistung, Clients, Grundrauschen, Auslastung, SSID), Wertbezeichnungen und gesunden Werten. |
| Zeilennamen | Optionale Spalten, deren Werte jede Zeile benennen, etwa der Verbindungsname eines Tunnels. Ohne sie werden Zeilen nach ihrem Index benannt. Ein Name kann aus einer Nachbartabelle mit demselben Index kommen (Fabric Engine benennt IS-IS-Nachbarschaften aus `rcIsisAdjHostName`) oder aus einer übergeordneten Tabelle, deren Index den dieser Tabelle beginnt (Aruba Instant benennt jedes Funkmodul nach seinem Access Point). Eine nach einem Namen indizierte Tabelle (ArubaOS indiziert seine SSIDs nach der SSID) wird nach ihrem dekodierten Index benannt. |
| Zeilenlimit | Wie viele Zeilen behalten werden: standardmäßig 100, höchstens 250. |

Zahlen werden als Zahlen gelesen, und Text, der mit einer Zahl beginnt, als diese Zahl (`"36"`, `"-95 dBm"`, `"80MHz"`), weil viele Hersteller Zahlen in Zeichenketten schreiben. Setzen Sie den Werttyp einer Spalte auf **Text only** für Werte, die nur numerisch aussehen. **Value labels** machen aus Codes Wörter (`0=inactive, 1=active`): Der Rohwert ist weiterhin das, was in Diagrammen gezeigt und verglichen wird, die Bezeichnung das, was angezeigt wird. **Healthy values** (`1`) sagen, welche Werte bedeuten, dass alles in Ordnung ist: Sie färben die Zeile auf der Seite **SNMP-Tabellen** des Geräts und steuern das Kriterium **SNMP-Tabellenzeile ist fehlerhaft**.

Manche Spalten von Hersteller-Vorlagen können die gelesene Zahl außerdem **anpassen**, für MIBs, die einen Wert in einer eigenen Einheit halten: ArubaOS meldet die Sendeleistung verdoppelt (gelesen × 0.5), Aruba Instant das Grundrauschen ohne Vorzeichen (× −1), Aerohive das Grundrauschen plus 256 (− 256) und der Controller von Extreme die Kanalbreite in 20-MHz-Schritten (× 20). Die angepasste Zahl ist das, was angezeigt, in Diagrammen gezeigt und verglichen wird, **Noise Floor Größer als -80** bedeutet also bei jedem Hersteller dasselbe, und der Tabelleneditor zeigt die Rechnung unter der Spalte.

Tabellen kommen aus einer [OID-Erfassungsvorlage](#oid-erfassungsvorlagen), gemeinsam für jedes verknüpfte Gerät (bis zu 10 Tabellen), oder vom Gerät selbst unter **Device-Specific SNMP Tables** (bis zu 10 weitere). Sie werden bei jeder Abfrage nach Schlüssel zusammengeführt, die Vorlage zuerst, und eine Gerätetabelle mit demselben Schlüssel ersetzt die der Vorlage. Beide Editoren bieten **Add a Vendor's Tables** an.

Die Sonde fragt jede Spalte als Teilbaum ab, innerhalb eines Budgets von 30 Sekunden, das sich alle Tabellen des Geräts teilen. Eine Tabelle, die nicht abgefragt werden kann, sagt warum und lässt die Abfrage nie fehlschlagen: Die Seite **SNMP-Tabellen** des Geräts behält ihre letzten guten Zeilen und sagt, dass der letzte Walk fehlgeschlagen ist, während Kriterien nur beurteilen, was dieser Walk geliefert hat, eine Zeitüberschreitung wird also nie als leere Tabelle gelesen. Jede numerische Zelle wird als Metrik `oneuptime.monitor.snmp.table.value` erfasst, mit den Attributen `snmpTableKey`, `snmpTableName`, `snmpTableColumn`, `snmpTableColumnOid`, `snmpTableRow` und `snmpTableRowIndex`, ein Dashboard kann also den Status jedes Tunnels oder die Sendeleistung jedes Funkmoduls zeigen, und ein Metrik-Monitor kann nach `snmpTableRow` gruppieren.

### Der WLAN-Tab

Ein Gerät, dessen Walk eine WLAN-Tabelle enthält — Access Points, Funkmodule oder SSIDs, wie die WLAN-Vorlagen der Hersteller sie mitbringen —, bekommt eine Seite **Wi-Fi**. Sie beginnt mit den aktiven Access Points (bei einem Controller), den eingeschalteten Funkmodulen, den Clients und den SSIDs und listet dann jeden Access Point, den ein Controller verwaltet, mit Zustand, Funkmodulen und Clients; jedes Funkmodul mit Band, Kanal, Frequenz, Kanalbreite, Sendeleistung, Clients, Grundrauschen und Airtime; und jede SSID mit Band und Clients. Spalten werden über ihre Rolle gefunden, die Tabellen jedes Herstellers, die ihre Spalten kennzeichnen, erscheinen also gleich.

Hersteller verteilen diese Angaben unterschiedlich, und die Seite setzt sie wieder zusammen:

- Die Frequenz wird aus Band und Kanal mit dem 802.11-Kanalplan berechnet (2.4, 5 und 6 GHz). Ein Controller, der die Frequenz dort meldet, wo seine MIB Kanal sagt (der von Extreme), wird umgekehrt gelesen.
- Ein Funkmodul, das kein Band meldet, wird über seinen Kanal eingeordnet: 1 bis 14 ist 2.4 GHz, 32 bis 177 ist 5 GHz, und eine Nummer, die nur 6 GHz verwendet (37, 53, 181…), ist 6 GHz.
- UniFi meldet Kanal, Sendeleistung und Clients pro SSID: Ein Funkmodul übernimmt sie von den SSIDs auf seinem Band.
- Aruba zählt Clients pro Funkmodul: Die Clients eines Access Points sind die seiner Funkmodule.
- Eine Schnittstelle, die kein Netzwerk aussendet (IQ Engine listet jede Schnittstelle, für diese mit N/A), wird nicht als SSID aufgeführt.
- Ein Netzwerk, das ein Access Point für sich selbst betreibt, ist keine SSID und wird daher weder aufgeführt noch gezählt: die drahtlose Mesh-Verbindung von UniFi (`vwire-…`) und das Netzwerk, über das UniFi neue UniFi-Geräte adoptiert (`element-…`), sowie die WDS- und Mesh-Dienste eines Extreme-Controllers. Eine versteckte SSID, die Sie selbst angelegt haben, wird wie jede andere aufgeführt.

Ein Gerät, das noch kein WLAN meldet, lässt die Seite die Vorlage seines Herstellers nennen, abgeglichen aus der letzten Abfrage wie beim automatischen Anwenden, und mit **Vorlage anwenden** anwenden; die Funkmodule erscheinen nach der nächsten Abfrage.

### Unterstützte WLAN-Hersteller

Was jeder WLAN-Hersteller per SNMP meldet und was nur seine Cloud hat:

| Hersteller | Access Points und Controller | Hersteller-Vorlage | Per SNMP gelesen | Braucht die Cloud-API des Herstellers (nicht gebaut) |
| --- | --- | --- | --- | --- |
| Cambium Networks | Enterprise-WLAN-Access-Points (cnPilot, XV, XE, XH) | Cambium Networks Enterprise Wi-Fi (cnPilot, XV, XE, XH) | Band, Kanal, Breite, Sendeleistung, Clients, Grundrauschen, Airtime und Zustand jedes Funkmoduls; SSIDs; CPU, Speicher | Flottenansichten in cnMaestro |
| Ubiquiti UniFi | UniFi-Access-Points (UAP, U6, U7, UK) | Ubiquiti UniFi Access Points | Band und Airtime jedes Funkmoduls; Kanal, Clients und Sendeleistung jeder SSID; CPU pro Kern, Speicher | Daten pro Client und Standortansichten in der UniFi Network Application |
| HPE Aruba | Instant-Cluster (AOS 8), über ihren virtuellen Controller | HPE Aruba Instant (AOS 8) | Status, CPU und Speicher jedes Access Points; Kanal, Sendeleistung, Grundrauschen, Auslastung, Clients und Zustand jedes Funkmoduls; SSIDs mit Clients | — |
| HPE Aruba | Mobility Controller (AOS 8) | HPE Aruba Mobility Controller (AOS 8) | Status jedes verwalteten Access Points; Band, Kanal, Sendeleistung, Auslastung und Clients jedes Funkmoduls; SSIDs mit Clients; CPU und Speicher des Controllers | — |
| HPE Aruba | Access Points unter AOS 10, verwaltet von Aruba Central | — | Erreichbarkeit (Ping) | Funkmodule, SSIDs und Clients: die Aruba-Central-API |
| Extreme Networks | IQ-Engine-Access-Points (HiveOS) | Extreme Networks IQ Engine (HiveOS) Access Points | Kanal, Sendeleistung und Grundrauschen jedes Funkmoduls; SSIDs; CPU, Speicher, Clients, Temperatur | Client- und Flottenansichten in ExtremeCloud IQ |
| Extreme Networks | ExtremeCloud IQ Controller (früher Extreme Campus Controller) und ExtremeWireless-Controller | Extreme Networks Wireless Controller (XIQ-C, ExtremeWireless) | Zustand und Clients jedes Access Points; Band, Kanal, Breite, Grundrauschen und belegte Airtime jedes Funkmoduls; WLANs mit Clients | — |
| TP-Link | Omada-Access-Points (EAP) | TP-Link Omada Access Points (EAP) | Die Anzahl der Clients, auf Firmware mit der EAP-Client-MIB von TP-Link | Funkmodule, Kanäle und SSIDs: die Omada-Controller-API |
| Juniper | Mist-Access-Points | — | Erreichbarkeit (Ping); Access Points, die ausfallen und zurückkommen, über die Webhooks von Mist | Alles andere: die Mist-Cloud-API |

Die Vorlagen werden aus `sysObjectID` und `sysDescr` jedes Geräts abgeglichen, das automatische Anwenden, **Hersteller jedes Geräts erkennen** der Massenaktion **Hersteller-Vorlage anwenden** und die WLAN-Seite wählen sie also, ohne dass man es ihnen sagt, außer der von TP-Link, die Sie selbst anwenden. So schalten Sie SNMP ein, je Hersteller:

- **Cambium**: In cnMaestro wird SNMP pro AP-Gruppe festgelegt (Configuration → Wi-Fi Profiles → AP Groups → Management → SNMP), mit einer v2c-Community oder einem v3-Benutzer. Fügen Sie jeden Access Point hinzu.
- **Ubiquiti UniFi**: Schalten Sie SNMP in der UniFi Network Application ein, die es auf den verwalteten Geräten setzt. Fügen Sie jeden Access Point hinzu.
- **HPE Aruba Instant**: Schalten Sie SNMP für den Cluster ein und fügen Sie die Adresse seines virtuellen Controllers als ein Gerät hinzu; er antwortet für jeden Access Point.
- **HPE Aruba Mobility Controller**: Fügen Sie den Controller hinzu; Campus-Access-Points antworten selbst nicht auf SNMP.
- **Extreme IQ Engine**: Schalten Sie SNMP in der Netzwerkrichtlinie ein, die ExtremeCloud IQ an die Access Points verteilt, und fügen Sie jeden Access Point hinzu.
- **Extreme Wireless Controller**: Schalten Sie SNMP in den Verwaltungseinstellungen des Controllers ein und fügen Sie den Controller hinzu.
- **TP-Link Omada**: Schalten Sie SNMP für den Standort im Omada Controller ein (Network Config → SNMP), fügen Sie die Access Points hinzu und wenden Sie die Vorlage auf ihrer Einstellungen-Seite oder mit **Hersteller-Vorlage anwenden** an.
- **Juniper Mist**: Mist-Access-Points antworten nicht auf SNMP. Fügen Sie sie als nur angepingte Geräte für die Erreichbarkeit hinzu und senden Sie den Webhook `device-updowns` von Mist an einen [Monitor für eingehende Anfragen](/docs/monitor/incoming-request-monitor), damit ein Access Point, der offline geht, einen Vorfall auslöst.

Die Tabelle eines Controllers behält bis zu 250 Zeilen: Bei einem Controller mit mehr als 250 Access Points oder Funkmodulen werden die übrigen nicht aufgeführt, und die Tabelle sagt das. Seine Zahlen der Access Points und Clients sind Integritäts-OIDs und zählen daher alles.

### Transceiver

Die SFP-, SFP+-, SFP28- und QSFP-Optiken in den Ports eines Geräts werden bei jeder Abfrage gelesen, die Schnittstellen abfragt: Es gibt nichts einzuschalten und keine Vorlage anzuwenden. Für jede Optik behält OneUptime:

- Was sie ist: Hersteller, Teilenummer, Seriennummer, Revision, Typ und Wellenlänge, wie die Optik sie meldet. Optiken von Drittanbietern (FS.com, FLEXOPTIX, Carritech und die übrigen) lesen sich genauso wie die eigenen des Switch-Herstellers.
- Ihre Messwerte: Temperatur, Versorgungsspannung, Laser-Bias-Strom sowie Sende- und Empfangsleistung aus ihrer digitalen optischen Überwachung (DOM, auch DDM genannt). Ein QSFP meldet Leistung und Bias pro Lane.
- Die eigenen Schwellenwerte des Geräts: die unteren und oberen Warn- und Alarmgrenzen, die der Switch für jeden Messwert meldet. Eine Optik wird an diesen gemessen und an nichts anderem; OneUptime erfindet nie eigene Grenzen.
- Einen Monat Empfangsleistung: den Tagesdurchschnitt der schwächsten Lane über die letzten 30 Tage. Ein verschmutzter Stecker, eine geknickte Faser oder eine verschleißende Optik zeigt sich hier Wochen, bevor die Verbindung abbricht.

Die Seite **Schnittstellen** des Geräts beginnt mit einer Karte **Transceiver**: Probleme zuerst, dann eine Zeile pro Optik mit Port, was sie ist, einem Status in Worten und ihren Messwerten. Ein Messwert über einem Schwellenwert wird eingefärbt und benannt (**Alarm niedrig**, **Warnung hoch**), und ein kleines Diagramm der Empfangsleistung des Monats steht neben dem RX-Wert; die Zeile eines QSFP zeigt seine schlechteste Lane. Klicken Sie auf eine Zeile für jede Lane gegen jeden Schwellenwert, den Verlauf der Empfangsleistung mit ihrem besten Tag und die Identität der Optik. Ein Gerät, das keine Optiken meldet, nur mit Kupferports oder einem Agenten, der sie nicht bereitstellt, zeigt gar keine Karte.

| Status | Bedeutet |
| --- | --- |
| Gesund | Jeder Messwert, für den das Gerät Schwellenwerte hat, liegt innerhalb. |
| Warnung | Ein Messwert liegt auf oder über einem Warnschwellenwert. |
| Alarm | Ein Messwert liegt auf oder über einem Alarmschwellenwert, oder das Gerät meldet einen Signalverlust oder einen Senderfehler. |
| Nicht erkannt | Der Port hatte eine Optik und meldet keine mehr, während der Port noch aktiviert ist. Die Seite nennt weiterhin, was dort war. |
| Keine Schwellenwerte | Die Optik meldet Messwerte, aber das Gerät meldet keine Grenzen, an denen sie zu messen wären. Warnen Sie dafür mit **SNMP-Transceiver-Messwert**. |
| Erkannt | Die Optik meldet gar keine Diagnosedaten: üblich bei Kupfer-SFPs und Direct-Attach-Kabeln. |
| Port deaktiviert | Der Port ist abgeschaltet, sein Laser ist also absichtlich aus: Seine Messwerte werden angezeigt, aber nie beurteilt. |

Die `sysObjectID` des Geräts bestimmt, woher die Messwerte kommen: zuerst aus der eigenen Tabelle des Herstellers, wo sie enthält, was die Standardtabelle nicht hat, und aus ENTITY-SENSOR-MIB als Rückfall.

| Geräte | Gelesen aus | Schwellenwerte |
| --- | --- | --- |
| Cisco | CISCO-ENTITY-SENSOR-MIB, über ENTITY-MIB den Ports zugeordnet | Ja |
| Arista | ENTITY-SENSOR-MIB, mit Schwellenwerten aus ARISTA-ENTITY-SENSOR-MIB | Ja |
| Juniper | JUNIPER-DOM-MIB, mit Messwerten pro Lane für Optiken mit mehreren Lanes | Ja |
| HPE Comware und H3C | HH3C-TRANSCEIVER-INFO-MIB | Ja |
| HPE Aruba ProCurve / ArubaOS-Switch | HP-ICF-TRANSCEIVER-MIB | Ja |
| MikroTik RouterOS | MIKROTIK-MIB (`mtxrOpticalTable`), mit Flags für Signalverlust und Senderfehler | Nein |
| Cambium Networks cnMatrix (4.5 und neuer) | CAMBIUM-NETWORKS-TRANSCEIVER-MIB | Nein |
| Brocade Fabric OS | FA-EXT-MIB (`swSfpStatTable`), als Text gelesen: `-inf` heißt kein Licht | Nein |
| Jedes andere Gerät | ENTITY-SENSOR-MIB (RFC 3433), über ENTITY-MIB den Ports zugeordnet | Nein |

Die erste Abfrage liest alles. Spätere Abfragen lesen nur, was sich ändert — die Messwerte und die Seriennummern, an denen eine getauschte Optik zu erkennen ist —, und der Rest (Schwellenwerte, Identität, welche Optik in welchem Port steckt) wird erneut gelesen, wenn eine Optik eingesteckt, entfernt oder getauscht wird, und mindestens einmal pro Stunde. Ein Gerät ohne eine dieser MIBs kostet eine Anfrage pro versuchter MIB. Das Lesen hat sein eigenes Budget von 20 Sekunden, und ein Lesen, das in eine Zeitüberschreitung läuft oder abgebrochen wird, behält die letzten guten Optiken des Geräts, statt sie als verschwunden zu melden.

Eine Optik, die in einem aktivierten Port fehlt, erscheint sofort als **Nicht erkannt** auf der Seite und zählt für Warnungen nach zwei Abfragen in Folge als fehlend, ein Agent, der einmal leer antwortet, alarmiert also niemanden. Eine Optik, die aus einem abgeschalteten Port gezogen wird, wird einfach vergessen, und eine stummgeschaltete Schnittstelle behält ihre Optik auf der Seite, löst aber nie eine Warnung aus.

Jeder Messwert ist auch eine Gerätemetrik, eine Reihe pro Port und Lane, in den Einheiten, die die Seite zeigt: `oneuptime.monitor.snmp.transceiver.temperature` (°C), `oneuptime.monitor.snmp.transceiver.voltage` (V), `oneuptime.monitor.snmp.transceiver.bias.current` (mA), `oneuptime.monitor.snmp.transceiver.tx.power` und `oneuptime.monitor.snmp.transceiver.rx.power` (dBm), mit den Attributen `interfaceName`, `interfaceIndex` und `lane`. Ein Dashboard kann das Licht einer Verbindung über Monate zeigen, und ein Metrik-Monitor kann dafür warnen.

Eine Untersuchung durch OneUptime AI zu einem Vorfall oder einer Warnung eines Netzwerkgerät-Monitors beginnt mit den Optiken der betroffenen Ports: ob sie noch erkannt werden, jeder Messwert gegen die Schwellenwerte des Geräts und die Empfangsleistung der letzten Wochen. Die KI kann auch die Optiken jedes Geräts lesen, wenn Sie danach fragen.

### Geräteidentität

Nach dem ersten erfolgreichen Walk liest OneUptime die SNMPv2-Systemgruppe und, wo das Gerät es unterstützt, ENTITY-MIB und füllt den Gerätedatensatz: Systemname, Beschreibung, Standort, Kontakt, Betriebszeit, Hersteller, Modell, Seriennummer und Firmware-Version. Auf FortiGate-, Juniper-, MikroTik- und Sophos-Geräten liest eine weitere Anfrage, was ENTITY-MIB leer lässt, aus der eigenen MIB des Herstellers. Die Enterprise-OID des Herstellers (`sysObjectID`) ist der Fingerabdruck des Geräts: Sie benennt den Hersteller und wählt die passende Hersteller-Vorlage. Dieselben Angaben erscheinen im [Inventar](/docs/inventory/cmdb-sync#asset-attribute-von-netzwerkgeräten) neben jedem anderen Asset.

Ein nur angepingtes Gerät behält den Namen und die Adresse, die Sie oder ein Erkennungsscan ihm gegeben haben. Was seine eigene Abfrage nicht gelesen hat, übernimmt es aus der Erkennung:

- Systemname, Beschreibung, `sysObjectID`, Standort, Kontakt, Modell, Seriennummer, Firmware und Softwareversion, die der letzte [Erkennungsscan](#geräte-mit-einem-netzwerkscan-erkennen) seiner Adresse über SNMP gelesen hat, sowie die Reverse-DNS- und NetBIOS-Namen, die er gefunden hat.
- Seine MAC-Adresse, aus der ARP-Tabelle eines abgefragten Routers an seinem Standort oder sonst vom ersten Ethernet-Port, den dieser Scan gelesen hat.
- Bei einem Gerät, das über einen DNS-Namen abgefragt wird, die Adresse, in die seine Sonde den Namen aufgelöst hat.

Diese Angaben werden neben den eigenen Feldern des Geräts gespeichert, nie in sie geschrieben, und jeder Scan, Router-Walk oder jede Abfrage, die eine davon erneut liest, bringt sie auf den neuesten Stand. Ein Scan liest MAC-Adresse, Modell, Seriennummer, Firmware und Softwareversion eines Hosts mit einigen weiteren Anfragen nach dessen Systemgruppe, höchstens fünf Sekunden pro Host. Ein Host, der darauf nicht mehr antwortet, zählt weiterhin als Host, der geantwortet hat, und was der Scan nicht lesen konnte, behält seinen letzten Wert. Die Übersicht des Geräts und sein Element im Inventar zeigen, welcher Scan, welcher Router oder welche Sonde jeden Wert gelesen hat und wann. Einen Wert, den Sie am Gerät gespeichert haben, ersetzt nichts. Findet ein Scan unter der Adresse des Geräts eine andere Maschine, etwa wegen eines umgezogenen DHCP-Leases, sagt die Übersicht das, und nichts, was dieser Scan dort gelesen hat, wird verwendet. Die Spalte **Hersteller / Modell** der Liste **Geräte** zeigt den Hersteller, den die Angaben des Geräts ergeben, und der Filter **Anbieter** der Liste und die Sortierung der Spalte finden jedes Gerät unter dem Hersteller, den die Spalte zeigt, ob er am Gerät gespeichert, von seiner Abfrage oder einem Scan gelesen oder von seinem Netzwerk-Controller oder der Liste der erkannten Geräte genannt wurde.

Ein Meraki-Switch, ein Meraki-Access-Point oder eine Meraki-Appliance liefert über SNMP weder Seriennummer noch Firmware: Direkt abgefragt beantwortet das Gerät die Systemgruppe und die Schnittstellentabellen, die sein Modell und seine MAC-Adresse liefern, und sonst nichts. Wenn eine [Meraki-Verbindung](/docs/monitor/network-traffic#cisco-meraki-ohne-netflow) die Organisation des Geräts liest, übernimmt das Gerät diese Werte und alles andere, was seine Abfrage leer lässt, aus dem Meraki-Dashboard, und seine Karte **Inventar** nennt die Verbindung in einer Zeile **Meraki**.

Um ein Gerät sofort erneut zu lesen, klicken Sie auf **Aktualisieren** auf seiner Karte **Inventar**. Seine Sonde fragt es innerhalb einer Minute ab, und seine Meraki-Verbindung liest die Organisation erneut. Die Karte sagt, wann der neue Lesevorgang eingetroffen ist oder dass die Sonde das Gerät nicht erreichen konnte. **Aktualisieren** gibt es für alle, die Netzwerkgeräte bearbeiten dürfen, bei einem Gerät, das eine Sonde abfragt oder das eine Meraki-Verbindung beschreibt. Sobald der neue Lesevorgang eingetroffen ist, zeigen ihn auch der Zustand des Geräts und seine Karte **Gerätedetails**. Wurde drei Minuten später nur das Meraki-Dashboard noch immer nicht gelesen, sagt die Karte das, mit einem Link zur Meraki-Verbindung auf der Seite **Datenverkehr** des Netzwerks, deren Zeile sagt, warum.

## Geräte mit einem Netzwerkscan erkennen

Statt Geräte einzeln hinzuzufügen, durchsuchen Sie von einer Sonde aus einen Adressbereich und importieren, was antwortet.

```mermaid title="Vom Scan zu abgefragten Geräten"
flowchart TB
    Scan["Erkennungsscan<br/>auf einer Sonde"]
    Ping["Jede Adresse im<br/>Bereich anpingen"]
    Check{"Scanmethode?"}
    Read["Name und Hersteller jedes<br/>Hosts per SNMP lesen"]
    Found["Gefundene Hosts"]
    Review["Ergebnisse prüfen:<br/>auswählen und importieren"]
    Rules["Regeln für automatischen<br/>Import: importieren selbst"]
    Devices["Geräte, abgefragt von<br/>der Sonde des Scans"]
    Scan --> Ping
    Ping --> Check
    Check -->|"SNMP"| Read
    Check -->|"ICMP"| Found
    Read --> Found
    Found --> Review
    Found --> Rules
    Review --> Devices
    Rules --> Devices
```

:::steps
### Die Erkennung öffnen
Gehen Sie zu **Netzwerk → Erkennung** und klicken Sie auf **Scan starten**. **Geräte erkennen** in der Netzwerk-**Übersicht** öffnet dasselbe Formular.

### Sagen, was gescannt wird
Geben Sie den Bereich in **Scanziel** ein, prüfen Sie die **Sonde** und wählen Sie die **Scanmethode**: **ICMP (Ping)**, mit der ein neuer Scan beginnt, oder **SNMP**.

### Zu versuchende Anmeldedaten hinzufügen
Nur ein SNMP-Scan fragt nach Anmeldedaten: Wenn Sie **SNMP** wählen, kommt der Schritt **SNMP-Anmeldedaten** hinzu, mit den Sätzen von Anmeldedaten, die versucht werden. Ein [ICMP-Scan](#icmp-scans) hat keinen zweiten Schritt, und **Scan starten** steht auf der ersten Seite.

### Den Scan starten
Klicken Sie auf **Scan starten**. Die Sonde durchsucht den Bereich und meldet, wie viele Hosts sie gescannt hat und wie viele geantwortet haben: wie viele auf SNMP geantwortet haben, oder bei einem ICMP-Scan, wie viele auf Ping. Um den Bereich später erneut zu durchsuchen, klicken Sie beim Scan auf **Erneut ausführen**.

### Importieren, was gefunden wurde
Klicken Sie beim Scan auf **Ergebnisse prüfen**, wählen Sie die Hosts zum Importieren aus und klicken Sie auf **Weiter**. Legen Sie fest, wie oft sie geprüft werden und ob jedes Gerät einen Monitor bekommt, und importieren Sie sie dann; siehe [Importieren, was ein Scan gefunden hat](#importieren-was-ein-scan-gefunden-hat).
:::

| Feld | Beschreibung | Pflichtfeld |
| --- | --- | --- |
| Scanziel | Die zu scannenden Adressen, in [CIDR- oder Oktettbereichsschreibweise](#schreibweise-des-scanziels). | Ja |
| Sonde | Die Sonde, die den Scan ausführt. Sie muss den Bereich direkt erreichen. Auf OneUptime Cloud muss es eine eigene sein: Die Sonden von OneUptime im Internet führen keine Scans aus. Ein Projekt mit genau einer benutzerdefinierten Sonde beginnt mit dieser. Ein Projekt ohne eigene Sonde erfährt das, mit **Sonde hinzufügen** neben dem Feld. | Ja |
| Scanmethode | **ICMP (Ping)** pingt jede Adresse im Bereich an und listet auf, was antwortet, ohne Anmeldedaten: ein [ICMP-Scan](#icmp-scans). **SNMP** pingt ebenfalls und fragt dann jeden antwortenden Host nach Name und Hersteller. Ein neuer Scan beginnt mit **ICMP (Ping)**; **Bearbeiten** ändert das später, und der Scan läuft erneut. | Ja |
| Anmeldedaten zum Ausprobieren | Der zweite Schritt eines SNMP-Scans: die zu versuchenden Sätze von Anmeldedaten, der Reihe nach. Jeder Host wird mit jedem Satz gefragt, bis einer antwortet, fügen Sie also einen Satz pro Gruppe von Geräten hinzu, die Version und Community oder v3-Benutzer teilen. **Weitere Anmeldedaten hinzufügen** fügt einen hinzu. | Wenn die Methode SNMP ist |

Unter **Weitere Felder** auf dem ersten Schritt eingeklappt, für die Scans, die sie brauchen:

| Feld | Beschreibung | Standard |
| --- | --- | --- |
| Name | Wofür der Scan ist, damit Sie ihn von anderen Scans unterscheiden. Die Liste zeigt das Scanziel, wenn er leer ist. | Leer |
| Windows-Namen nachschlagen (NetBIOS) | Jeden Host ohne SNMP-Systemnamen über UDP 137 nach seinem NetBIOS-Namen fragen, seinem Windows-Computernamen. Dieser Name hat Vorrang vor dem Reverse-DNS-Namen des Hosts. Nur private Adressen und benutzerdefinierte Sonden; siehe [Wie erkannte Geräte benannt werden](#wie-erkannte-geräte-benannt-werden). | An |
| Geräte nach ihrem kurzen Hostnamen benennen | Importierte Geräte nach dem ersten Teil eines vollqualifizierten Hostnamens benennen: `core-sw-01` statt `core-sw-01.corp.example.com`. | Aus |
| Diesen Scan wiederholen | Den Scan in einem Intervall erneut ausführen, dem **Intervall für erneuten Scan (Minuten)**, mindestens 15 Minuten, damit die Erkennung weiterläuft; siehe [Regeln für den automatischen Import](#automatisch-importieren-mit-regeln-für-den-automatischen-import). Hosts, die ein wiederholter Scan findet, warten auf Ihre Prüfung, es sei denn, eine Regel für den automatischen Import passt auf sie. Ausgeschaltet zeigt der Scan **Bei Bedarf** und läuft erneut, wann immer Sie auf **Erneut ausführen** klicken. | Aus |

### Schreibweise des Scanziels

Das Scanziel nimmt zwei Schreibweisen an, beide nur für IPv4. CIDR ist ein zusammenhängendes Subnetz:

```text
192.168.1.0/24
10.0.5.0/28
```

Die Netzwerk- und die Broadcast-Adresse werden übersprungen, ein `/24` durchsucht also 254 Hosts. `/31` und `/32` haben keine Netzwerk- oder Broadcast-Adresse zum Überspringen, jede Adresse darin wird also gescannt.

In einem Oktettbereich darf jedes der vier Oktette statt einer Zahl ein inklusiver Bereich `low-high` sein:

```text
10.16-22.0-255.51-66
10.48-50.0-255.51-66
192.168.1.10-40
10.0.0.5
```

Jede Adresse im Ergebnis wird gescannt, und keine gilt als Netzwerk- oder Broadcast-Adresse, weil es keine Präfixlänge gibt, aus der sich eine ableiten ließe: `10.0.0.0-255` schließt `10.0.0.0` und `10.0.0.255` ein.

- Jedes Oktett ist eine Zahl von 0 bis 255 oder ein Bereich, dessen untere Grenze zuerst kommt. `10.22-16.0.1` wird als umgekehrter Bereich abgelehnt, statt still nichts zu scannen.
- Eine bloße Adresse (`10.0.0.5`) scannt genau diesen Host.
- Ein Scan umfasst höchstens 32.768 Adressen. Ein größeres Ziel wird beim Speichern des Scans abgelehnt: Teilen Sie es auf mehrere Scans auf oder grenzen Sie die Bereiche ein.

Ziele werden beim Speichern des Scans geprüft, ein Tippfehler erscheint also im Formular statt Minuten später als fehlgeschlagener Scan.

Oktettbereiche gibt es für Netzwerke, die nicht wie CIDR-Blöcke geformt sind. `10.16-22.0-255.51-66` durchsucht `.51` bis `.66` in jedem `/24` von `10.16` bis `10.22`: 28.672 Adressen. In CIDR geschrieben bräuchte das 1.792 Scans, und der kleinste CIDR-Block, der es enthält (`10.16.0.0/13`), umfasst 512k Adressen, 95% davon nicht der Mühe wert.

### Was ein Scan importiert

Jeder Host, den ein Scan findet, wird als sondenabgefragtes Gerät importiert, mit der Sonde des Scans zugewiesen und eingeschalteter Abfrage, er hat also ab seiner ersten Abfrage einen Status. Was sich zwischen den Hosts unterscheidet, ist, was mitkommt:

- Hosts, die auf SNMP geantwortet haben, werden mit der antwortenden Adresse als Hostname, dem wie unten gewählten Namen und den Anmeldedaten importiert, die geantwortet haben, ein v3-Scan importiert also Geräte, die sofort per v3 abfragbar sind und gleich Schnittstellen und Inventar erfassen.
- Hosts, die auf Ping, aber nicht auf SNMP geantwortet haben — jeder Host, den ein [ICMP-Scan](#icmp-scans) findet, und die Hosts, die ein SNMP-Scan nicht identifizieren konnte —, werden ohne Anmeldedaten importiert. Die Sonde pingt sie nach ihrem Zeitplan an; fügen Sie später Anmeldedaten hinzu, auf dem Gerät oder als Profil auf ihm oder seinem Standort, und dieselbe Sonde beginnt, sie auch abzufragen.

Ein Host, der bereits als Gerät registriert ist, ist als **Bereits hinzugefügt** markiert und wird nie zweimal importiert. Ein Host wird dem Gerät zugeordnet, das die Sonde des Scans kennt: einem, das sie abfragt, sonst dem einen mit dieser Adresse an einem Standort, an dem sie Geräte abfragt oder Standardsonde ist. Jede Filiale kann ihre eigene `10.0.0.5` haben, daher gilt ein Host wegen des Geräts eines anderen Standorts mit derselben Adresse nicht als **Bereits hinzugefügt**. Eine Sonde, die nichts abfragt und an keinem Standort Standardsonde ist, ordnet ihn dem einzigen Gerät im Projekt mit dieser Adresse zu. Haben mehrere Geräte die Adresse, sagt die Zeile des Hosts, welches er ist und warum, oder warum die Sonde sie nicht unterscheiden kann, mit Links zu den Geräten. Kann die Sonde nicht erkennen, welches von zwei Geräten mit der Adresse sie gefunden hat, zeigt der Host **Bereits hinzugefügt** und lässt sich nicht auswählen: Geben Sie dem richtigen Gerät seinen Monitor auf dessen eigener Seite. Die Abfrage gibt jedem importierten Gerät einen Status; um zu erfahren, wenn eines ausfällt, geben Sie ihm einen Monitor: Wählen Sie beim Import **Eine Überwachung pro Gerät**, oder lassen Sie eine [Warnungsrichtlinie](#warnungsrichtlinien) jedem Gerät, das sie abdeckt, einen geben. Ein registrierter Host, der bereits einen Monitor hat, zeigt stattdessen **Bereits überwacht**, mit einem Link zu seinem Monitor. Einer ohne Monitor lässt sich erneut auswählen, um ihm einen zu geben: Der Import gibt dem Gerät den Monitor der Vorlage und ändert sonst nichts an ihm.

Wenn die Hosts, die Sie importieren, SNMP-Hosts enthalten, bietet der Schritt **Überwachung** des Imports den Schalter **Bei jedem SNMP-Host beim ersten Abruf die Hersteller-Vorlage anwenden (empfohlen)** an, standardmäßig an: Jedes importierte SNMP-Gerät bekommt die [Hersteller-Vorlage](#hersteller-integritätsvorlagen) für das, was sein erster Walk meldet, ihre Integritäts-OIDs und SNMP-Tabellen, genau wie Geräte, die eine Regel für den automatischen Import hereinbringt. Ein Gerät, dessen Hersteller keine Vorlage hat, bleibt, wie es ist. Schalten Sie den Schalter für einen Stapel aus, der ohne beginnen soll.

### Importieren, was ein Scan gefunden hat

**Ergebnisse prüfen** öffnet die Hosts des Scans, bei einem laufenden Scan die bisher gefundenen, in einem Dialog, der sie in drei Schritten importiert:

1. Der Schritt **Geräte auswählen** listet jeden Host unter dem Namen, den sein Gerät bekommt, mit seiner Adresse und seinem Hersteller; jeder noch nicht hinzugefügte Host ist anfangs ausgewählt, und auch ein bereits hinzugefügter Host ohne Monitor lässt sich auswählen, um ihm einen zu geben: Er zeigt dann **Erhält einen Monitor**. Suchen Sie nach Name, DNS-Name, Adresse oder Hersteller, oder geben Sie ein Subnetz (`10.48.11.0/24`) oder einen Oktettbereich (`10.48.11-12.0-255`) ein, um die Hosts darin aufzulisten. **Antwort** (**SNMP** oder **Kein SNMP**) und **Name** (**Benannt** oder **Nur Adresse**) grenzen die Liste weiter ein. Das Kontrollkästchen über der Liste wählt jeden angezeigten Host auf allen Seiten aus oder ab, und importiert werden nur die ausgewählten Hosts, die die Liste zeigt.
2. Der Schritt **Überwachung** fragt nach dem **Prüfintervall**, wie oft die Sonde des Scans die Geräte prüft (es wird das **Abfrageintervall (Minuten)** jedes Geräts), und danach, wer erfährt, wenn eines ausfällt. **Nur Status** importiert sie mit einem Status und ohne Monitor. **Eine Überwachung pro Gerät** gibt jedem einen Monitor aus der Vorlage, die Sie unter **Überwachungsvorlage** wählen: Der Monitor einer Netzwerkgerät-Vorlage wertet die Abfragen des Geräts aus, der Monitor einer Ping-, IP-, Port- oder NTP-Vorlage prüft die eigene Adresse des Geräts von der Sonde des Scans aus, nach dem Zeitplan der Vorlage, und der Monitor einer Website-, API- oder SSL-Zertifikat-Vorlage prüft auf dieselbe Weise die URL der Vorlage, mit der Adresse jedes Geräts als Host und mit Schema, Port, Pfad und Abfragezeichenfolge, wie sie dort stehen. Vorlagen anderer Arten können kein Gerät prüfen und werden nicht aufgeführt; **Vorlagen verwalten** öffnet Ihre Vorlagen in einem neuen Tab, und eine Vorlage, die Sie dort anlegen, steht in der Liste, sobald Sie zurückkommen. Vor dem Import zeigt der Schritt, was jede Prüfung der Vorlage auslöst: einen Vorfall, eine Warnung oder nur den Status des Monitors. Die Prüfungen einer Netzwerkgerät-Vorlage, die einen SNMP-Walk lesen, stehen unter **Nur SNMP-Geräte**, weil Hosts, die nur auf Ping geantwortet haben, angepingt, aber nicht abgefragt werden, bis sie SNMP-Anmeldedaten haben; haben alle Hosts nur auf Ping geantwortet, sind diese Prüfungen in einer Zeile zusammengefasst. Die Vorlage **Network device alert pack (recommended)** wird zuerst angeboten, und ein Projekt, das sie noch nicht hat, bekommt sie beim Import. Die Zusammenfassung neben der Auswahl sagt, was der Import anlegen wird, auch wie viele Geräte Ihr Tarif nicht mehr überwachen kann, und zählt die bereits hinzugefügten Geräte, die einen Monitor erhalten, getrennt von den neuen.
3. Der Schritt **Importieren** zählt Geräte und Monitore getrennt, während jedes angelegt, als bereits vorhanden erkannt wird oder fehlschlägt. Am Ende verlinkt er auf das Angelegte und listet unter dem Grund jeden Host, den er nicht importiert hat, und jedes Gerät, das er ohne seinen Monitor importiert hat. Ein erneuter Versuch versucht nur die fehlgeschlagenen Hosts noch einmal und legt nie etwas doppelt an. **Import anhalten** hält nach dem Host an, der gerade importiert wird, und behält, was angelegt wurde.

Der Import läuft auf dem Server und handelt in Ihrem Namen: Jedes Gerät und jeder Monitor wird mit Ihren Berechtigungen angelegt, und was Sie nicht anlegen dürfen, wird mit dem Grund aufgeführt. Sie können den Dialog jederzeit schließen: Die Zeile des Scans zeigt, wie weit der Import ist, und **Fortschritt anzeigen** öffnet ihn wieder. **Weitere Geräte importieren** beginnt neu mit den Hosts, die übrig sind. Ein Import umfasst bis zu 5.000 Hosts; importieren Sie einen größeren Scan in Teilen, nach Subnetz oder danach, worauf die Hosts geantwortet haben. Die Importe eines Projekts laufen nacheinander: Einer, der angefordert wird, während ein anderer läuft, wartet auf ihn.

### Einen Scan erneut ausführen

Ein Scan ist mit seinem ersten Lauf nicht verbraucht. Um denselben Bereich erneut zu durchsuchen, etwa nachdem neue Geräte installiert wurden, klicken Sie in der Zeile des Scans, unter dem Zeitpunkt seines letzten Laufs, auf **Erneut ausführen**. Derselbe Scan läuft erneut, mit seinem eigenen Ziel, seiner Sonde, seiner Scanmethode und seinen Anmeldedaten, es entsteht also kein zweiter Scan: Seine Zeile zeigt **In der Warteschlange**, dann **Scan läuft**, und die Ergebnisse des neuen Laufs ersetzen die vorherigen, sobald sie eintreffen. Geräte, die Sie bereits importiert haben, bleiben, wie sie sind. Ein Scan, der sich nicht wiederholt, zeigt in der Liste **Bei Bedarf** und läuft, wann immer Sie auf **Erneut ausführen** klicken.

**Erneut ausführen** erscheint, sobald ein Lauf beendet ist, abgeschlossen oder fehlgeschlagen: Solange ein Scan in der Warteschlange steht oder läuft, steht sein Fortschritt an der Stelle der Schaltfläche, und ein zweiter Lauf wird abgelehnt. Abgelehnt wird ein Lauf auch, solange die Sonde des Scans nicht mit OneUptime verbunden ist, damit der Scan seine letzten Ergebnisse behält; starten Sie die Sonde, oder wählen Sie unter **Bearbeiten** eine andere Sonde. Ein Scan, der sich wiederholt, behält seinen Zeitplan: Er wiederholt sich so oft wie zuvor, und sein nächster Lauf zählt ab dem Ende dieses Laufs. Einen Scan auszuführen erfordert die Berechtigung, Erkennungsscans zu bearbeiten; seine Zeile nennt, wer ihn zuletzt ausgeführt hat, und die Audit-Protokolle verzeichnen jeden Lauf als dessen Änderung. Ein API-Schlüssel mit dieser Berechtigung kann einen Scan ebenfalls ausführen, mit `POST /api/network-device-discovery-scan/<scan ID>/run`.

### Wie erkannte Geräte benannt werden

Ein erkannter Host wird nach dem ersten dieser Namen benannt, den er hat:

1. Sein SNMP-Systemname (`sysName`), der Name, den das Gerät selbst meldet. Ein Platzhalter wie `localhost` oder eine IP-Adresse zählt nicht.
2. Sein NetBIOS-Name, der Computername, den ein Windows- oder Samba-Host selbst meldet, wenn der Scan **Windows-Namen nachschlagen (NetBIOS)** aktiviert hat. Er behält die Schreibweise, die der Host meldet: `WB0024KDS03`.
3. Sein Reverse-DNS-Name, der PTR-Eintrag, den die Sonde nach dem Scan nachschlägt.
4. Seine IP-Adresse.

Die eigenen Namen des Geräts kommen zuerst, weil seine Besitzer sie verwenden: Ein Windows-Host namens `WB0024KDS03` behält diesen Namen, auch wenn seine Reverse-Zone ihn `wb-0024-kds03.wbhq.com` nennt. Der Reverse-DNS-Name bleibt ebenfalls erhalten: **Ergebnisse prüfen** zeigt ihn neben der Adresse, und das Gerät behält ihn als seinen **DNS-Name**. NetBIOS kürzt einen Computernamen auf 15 Zeichen, ein NetBIOS-Name, der der Anfang eines längeren Reverse-DNS-Namens ist (`WB-0024-KITCHEN` für `wb-0024-kitchen-display-03.wbhq.com`), weicht also dem Reverse-DNS-Namen.

**Ergebnisse prüfen** zeigt den Namen, den ein Gerät bekommen wird, und es bekommt denselben Namen, ob Sie es dort importieren oder eine [Regel für den automatischen Import](#automatisch-importieren-mit-regeln-für-den-automatischen-import) es tut. Der Hostname des Geräts ist immer seine IP-Adresse. Solange der Name eines Geräts noch der ist, den die Erkennung ihm gegeben hat, zeigt seine Übersicht als **Namensquelle**, woher der Name kam.

**Geräte nach ihrem kurzen Hostnamen benennen** kürzt einen vollqualifizierten Namen auf seine erste Komponente: `core-sw-01.corp.example.com` wird als `core-sw-01` importiert. Das gilt für einen Reverse-DNS-Namen und für einen `sysName`, der ein vollqualifizierter Hostname ist; alles andere (`Core Switch`, `ubuntu-22.04`, eine IP-Adresse) bleibt, wie es ist. Es ändert nur, wie Geräte heißen, ein erneuter Scan ist also nicht nötig: **Ergebnisse prüfen** und Regeln für den automatischen Import verwenden es, wenn sie das nächste Mal einen Host benennen, und bereits importierte Geräte behalten ihre Namen.

Ein Gerät, das von einem Host mit Reverse-DNS-Namen importiert wurde, behält den vollen Namen als seinen **DNS-Name**, ob der Scan kurze Namen verwendet oder nicht. Er wird in der Übersicht des Geräts angezeigt, die Suche der Liste **Geräte** findet ihn, und Standortzuweisungsregeln gleichen Hostnamenmuster damit ab, eine Regel `*.store-0660.corp.example.com` ordnet also weiterhin ein Gerät zu, dessen Name seine Domain verloren hat. Ein NetBIOS-Name wird nie als DNS-Name gespeichert: Der Host meldet ihn über sich selbst, und er ist kein DNS-Eintrag.

> [!WARNING]
> Beschriftungs- und Eigentümerregeln gleichen den Namen des Geräts ab. Ein Muster, das für DNS-Namen (`*.wbhq.com`) oder volle Namen (`*.corp.example.com`) geschrieben wurde, passt nicht auf ein Gerät, das nach seinem eigenen oder seinem kurzen Namen benannt ist. Standortzuweisungsregeln versuchen auch den DNS-Namen und passen daher weiterhin.

Um bereits importierte Geräte zu kürzen, wählen Sie sie in der Liste **Geräte** aus und verwenden **Shorten Names to Hostname**. Die Bestätigung zeigt, wie viele Geräte umbenannt werden, mit Beispielen. Ein Gerät ohne DNS-Namen behält seinen vollen Namen als DNS-Namen, es sei denn, dieser Name ist auch sein SNMP-Systemname oder lang genug, um beim Import gekürzt worden zu sein. Ein Gerät wird übersprungen, wenn ein anderes Gerät schon seinen kurzen Namen hat, wenn zwei ausgewählte Geräte denselben kurzen Namen bekämen oder wenn sich sein Name nach Ihrer Auswahl geändert hat. Standortzuweisungsregeln laufen für jedes umbenannte Gerät erneut; Beschriftungs- und Eigentümerregeln nicht, verwenden Sie also [Jetzt ausführen](/docs/configuration/run-rules-now) bei einer Regel, die Gerätenamen abgleicht. Bestehende Ping-Monitore behalten ihre Namen, und Metrikreihen, die mit dem Gerätenamen beschriftet sind, beginnen eine neue Reihe unter dem neuen Namen.

:::details NetBIOS-Namen: wie die Abfrage funktioniert
Windows- und Samba-Hosts haben oft keinen SNMP-Agenten, ohne dies würden sie also unter einem Reverse-DNS-Namen aufgeführt, den ihre Besitzer womöglich nicht verwenden, oder unter ihrer Adresse. Mit **Windows-Namen nachschlagen (NetBIOS)** an fragt die Sonde nach dem Scan jeden Host ohne SNMP-Systemnamen mit einer NBSTAT-Anfrage an UDP 137 nach seinem NetBIOS-Namen, Hosts ohne Reverse-DNS-Namen zuerst. Die Option ist für neue Scans an und für Scans aus der Zeit vor ihr aus; sie ein- oder auszuschalten behält die Ergebnisse des Scans und wirkt beim nächsten Lauf des Scans. Sie ist nach bestem Bemühen:

- Gefragt werden nur Hosts an privaten (`10.0.0.0/8`, `172.16.0.0/12`, `192.168.0.0/16`) und Carrier-Grade-NAT-Adressen (`100.64.0.0/10`). Öffentliche Adressen nie.
- Globale Sonden senden die Anfragen nie, was immer der Scan sagt. Führen Sie den Scan von einer [benutzerdefinierten Sonde](/docs/probe/custom-probe) im Netzwerk aus und erlauben Sie UDP 137 von der Sonde und die Antworten zurück.
- Der Name behält die Schreibweise, die der Host meldet (`FILESRV01`), und wird nur verwendet, wenn er 1 bis 15 Zeichen hat, eine gültige Hostnamen-Komponente ist und einen Buchstaben enthält.
- Die Abfrage fragt höchstens 2.000 Hosts pro Scan und verlängert das Ende des Scans um bis zu etwa eine Minute. Eine benutzerdefinierte Sonde kann die Zahl der Hosts mit `PROBE_DISCOVERY_NETBIOS_MAX_HOSTS` erhöhen. Wenn die Obergrenze oder das Zeitlimit sie vorzeitig beendet, sagt die Statusmeldung des Scans, wie viele Hosts nicht gefragt wurden, und ein Host, der nicht antwortet, behält seinen Reverse-DNS-Namen oder seine Adresse als Namen.
- NBSTAT-Anfragen an viele Hosts können Regeln von Intrusion-Detection-Systemen auslösen. Schalten Sie die Option bei Scans von Netzwerken aus, wo das zählt, oder informieren Sie vorher Ihr Sicherheitsteam.
:::

:::details Wenn ein Host keinen Namen hat
Ein Host, der in **Ergebnisse prüfen** unter seiner Adresse aufgeführt ist, zeigt **Kein Name gefunden** und ein (i) daneben. Fahren Sie mit der Maus über das (i) oder fokussieren Sie es, um zu sehen, was jeder Weg der Benennung ergeben hat:

- SNMP: Der Scan hat SNMP nicht geprüft, der Host hat nicht geantwortet, oder er hat ohne Systemnamen oder mit einem geantwortet, der kein Name sein kann, etwa `localhost` oder eine IP-Adresse.
- NetBIOS: Die Option ist für den Scan aus, der Scan lief auf einer globalen Sonde, die Adresse wurde nicht gefragt (eine öffentliche Adresse, oder die Host- bzw. Zeitgrenze war erreicht), oder der Host hat auf UDP 137 nicht geantwortet.
- Reverse-DNS: Der DNS-Server der Sonde hat keinen PTR-Eintrag für die Adresse, hat einen zurückgegeben, der kein gültiger Hostname ist, hat nicht rechtzeitig geantwortet, ist fehlgeschlagen (SERVFAIL), hat die Anfrage abgelehnt oder war nicht erreichbar; oder die Adresse wurde nie nachgeschlagen, weil dem Scan die Zeit für Namensabfragen ausging oder der DNS-Server überhaupt nicht antwortete.

Die Sonde schlägt Namen über ihre eigenen DNS-Server nach, die in `/etc/resolv.conf` dort, wo sie läuft: die des Hosts bei den mitgelieferten Docker-Compose-Sonden, das DNS des Clusters bei einer Sonde in Kubernetes. Das sind womöglich nicht die Server, die Ihr Arbeitsplatzrechner fragt; wenn also ein Host, von dem Sie wissen, dass er einen PTR-Eintrag hat, keinen Eintrag zeigt, führen Sie `oneuptime lookup <address>` [im Container oder Pod der Sonde](/docs/probe/custom-probe#aus-der-sonde-heraus-testen) aus, um zu sehen, was jeder ihrer DNS-Server antwortet. Eine Abfrage, die in eine Zeitüberschreitung läuft oder fehlschlägt, wird einmal wiederholt, solange die Zeit des Scans für Namensabfragen reicht, wobei jeder konfigurierte Nameserver der Reihe nach gefragt wird (bis zu drei), und nur das „kein PTR-Eintrag“ des ersten Nameservers ist endgültig. Wenn Abfragen weiterhin fehlschlagen, sagt die Statusmeldung des Scans, für wie viele Hosts, und ein erneuter Scan versucht es wieder. Namen in `/etc/hosts` der Sonde werden verwendet, bevor DNS gefragt wird.
:::

:::details Bessere Namen, die später gefunden werden
Ein Scan findet nicht immer beim ersten Mal den besten Namen eines Hosts. Die Teilergebnisse, die ein laufender Scan hochlädt, enthalten keine Namen, weil Reverse-DNS- und NetBIOS-Namen einmal nach dem Scan nachgeschlagen werden; ein Host, der aus ihnen importiert wird — von einer Regel für den automatischen Import oder aus **Ergebnisse prüfen**, während der Scan noch läuft —, wird also zunächst nach seiner IP-Adresse benannt. Eine NetBIOS-Antwort kann verloren gehen, und ein Host kann nach dem Import einen SNMP-Agenten bekommen.

Ein Gerät, das die Erkennung benannt hat, merkt sich deshalb, woher sein Name kam. Wenn ein abgeschlossener Scan seiner Adresse einen besseren Namen findet — seinen SNMP-Systemnamen oder NetBIOS-Namen statt seines Reverse-DNS-Namens, irgendeinen Namen statt seiner IP-Adresse —, wird das Gerät auf den Namen umbenannt, den ein Import ihm jetzt geben würde, und sein DNS-Name wird ergänzt, wenn es keinen hat. Hat schon ein anderes Gerät diesen Namen, wird das Gerät mit seiner Adresse in Klammern benannt (`FILESRV01 (10.0.0.5)`), und ist auch das vergeben, behält es seinen Namen. Ein Scan ändert nur das Gerät, das seine Sonde unter der Adresse kennt, also das, durch das ein Host als **Bereits hinzugefügt** gilt: Das Gerät eines anderen Standorts mit derselben Adresse behält seinen Namen und seine Angaben, und wenn die Sonde nicht sagen kann, welches von mehreren Geräten sie gefunden hat, wird keines geändert.

Ein Name wird immer nur verbessert: Ein Gerät behält seinen Namen, wenn sich sein DNS-Eintrag ändert oder ein späterer Scan keine NetBIOS-Antwort bekommt. Ein Gerät mit DNS-Namen wird nur von einem Scan umbenannt, der genau diesen DNS-Namen unter seiner Adresse findet; wenn die Adresse inzwischen zu einer anderen Maschine gehört (etwa ein umgezogenes DHCP-Lease), übernimmt das Gerät also nicht den Namen dieser Maschine. Ein Gerät, das Sie umbenannt haben — auf seiner Einstellungen-Seite, über die API oder mit **Shorten Names to Hostname** —, wird nie von einem Scan umbenannt, und ebenso wenig ein Gerät, das von einer [Benennungsregel](#geräte-nach-ihrer-namenskonvention-benennen) benannt wurde. Geräte, die importiert wurden, bevor die Erkennung die Herkunft von Namen festhielt, behalten ihre Namen, außer dass eines, das ein noch laufender Scan unter seiner IP-Adresse importiert hat, umbenannt wird, wenn dieser Scan abschließt.
:::

### Geräte nach Ihrer Namenskonvention benennen

Wenn Ihre Geräte einer eigenen Namenskonvention folgen — `UN1216MNUPLR01` ist der Menü-Player der Filiale 1216 —, halten Sie sie als **Benennungsregeln** unter **Netzwerk → Regeln → Benennungsregeln** fest, und die Erkennung benennt Geräte danach statt nach dem, was sie findet. Eine Regel sagt, welche Geräte gemeint sind (ein IP-Bereich, der erkannte Name, die MAC-Adresse, der Hersteller und der Standort, mit denselben Bedingungen wie bei jeder Netzwerkregel) und wie sie heißen: ein **Namensmuster**, ein Text, in dem die Teile, die sich von Gerät zu Gerät unterscheiden, in geschweiften Klammern stehen.

| Platzhalter | Wird ersetzt durch | Beispiel |
| --- | --- | --- |
| `{site.code}` | Den **Standortcode** des Standorts, zu dem das Gerät gehört (legen Sie ihn in den Einstellungen des Standorts fest) | `1216` |
| `{site}` | Den Namen des Standorts des Geräts | `Unit 1216` |
| `{discoveredName}` | Den Namen, den die Erkennung gefunden hat, wie oben beschrieben | `dmb-5` |
| `{ip}`, `{ip.1}` … `{ip.4}` | Die IP-Adresse oder einen ihrer vier Teile | `51` |
| `{mac}` | Die MAC-Adresse, 12 Ziffern und Buchstaben | `00050BB07FFC` |
| `{vendor}` | Den Hersteller des Geräts | `SICOM Systems` |
| `{lookup}` | Den Wert, den die Nachschlagetabelle der Regel dem Gerät zuordnet | `MNUPLR01` |
| `{n}`, `{nn}`, `{nnn}` | Die niedrigste Zahl, die den Namen eindeutig macht: `1`, `01`, `001` | `01` |

Auf einen Platzhalter können Filter folgen, einer nach dem anderen: `upper`, `lower`, `first:N`, `last:N`, `digits` und `nospaces`. `{vendor|first:3|upper}` ergibt `SIC`, und `{site|digits}` ergibt `1216` für einen Standort namens „Unit 1216“. Das Regelformular bietet jeden Platzhalter als Schaltfläche an und zeigt schon beim Tippen, wie ein Beispielgerät heißen würde.

Manche Konventionen sind eher eine Tabelle als eine Formel: Im Subnetz jeder Filiale ist das Gerät unter `.51` der Menü-Player `MNUPLR01`, das unter `.151` der linke Bildschirm `MNUSCR01`. Öffnen Sie im Schritt **Name** der Regel den Abschnitt **Nachschlagetabelle**, wählen Sie, was ihr Schlüssel ist — der letzte Teil der IP-Adresse, die IP-Adresse, die MAC-Adresse oder der erkannte Name —, und tippen Sie die Zeilen ein, fügen Sie zwei Spalten aus einer Tabellenkalkulation ein oder importieren Sie eine CSV-Datei (**CSV exportieren** speichert sie wieder als Datei). Dann benennt `UN{site.code}{lookup}` die Menütafeln aller Filialen mit einer einzigen Regel.

Die Regeln werden der Reihe nach von oben in der Liste geprüft, und Sie ändern ihre Reihenfolge per Ziehen. Die erste aktivierte Regel, die auf ein Gerät passt und jeden Wert hat, den ihr Muster braucht, benennt es. Ein Gerät, das eine Regel nicht benennen kann — sein Standort hat keinen Code, seine Adresse hat keine Zeile in der Nachschlagetabelle —, wird der nächsten Regel überlassen. Gerätenamen sind in einem Projekt eindeutig: Ein Muster mit einer Nummer nimmt deshalb die niedrigste noch freie Nummer — `UN{site.code}DRTPLR{nn}` zählt in jeder Filiale ab `01` —, und wenn ein Muster ohne Nummer einen Namen ergibt, den schon ein anderes Gerät trägt, behält das Gerät seinen erkannten Namen.

Regeln benennen ein Gerät, wenn es importiert wird: aus **Ergebnisse prüfen**, aus **Erkannte Geräte** mit **Zur Überwachung hinzufügen** und durch Regeln für den automatischen Import. **Ergebnisse prüfen** zeigt unter jedem Host den Namen, unter dem sein Gerät angelegt wird — **Wird benannt als** `UN1216DRTPLR02` —, oder warum eine Regel ihn nicht benennen kann, und **Zur Überwachung hinzufügen** listet die Namen auf dieselbe Weise. Ein Gerät, das von einer Regel benannt wird, behält den Namen, den die Erkennung gefunden hat, als **Erkannter Name** und wird an dem Standort angelegt, den ihm die Standortzuweisungsregeln geben, sodass sein Name und sein Standort immer zusammenpassen. Ein späterer Scan benennt es nie um, auch wenn er einen besseren Namen findet. Ein Gerät, das noch den Namen trägt, den ihm die Erkennung gegeben hat, etwa eines, das unter seiner IP-Adresse importiert wurde, während sein Scan noch lief, wird von den Regeln benannt, sobald ein abgeschlossener Scan einen besseren Namen dafür findet.

Um die Geräte, die Sie schon haben, an die Konvention anzupassen, klicken Sie auf der Seite Benennungsregeln auf **Auf vorhandene Geräte anwenden** oder wählen Sie Geräte in der Liste **Geräte** aus und verwenden Sie **Benennungsregeln anwenden**. Nichts wird umbenannt, bevor Sie bestätigen: Die Vorschau listet jedes Gerät, dessen Name den Regeln nicht folgt, mit dem Namen, den es bekäme, die Geräte, die eine Regel noch nicht benennen kann, mit dem Grund, und zählt die Geräte, die ihnen schon folgen. Geräte, die von der Erkennung oder einer Regel benannt wurden, sind angekreuzt; Geräte, deren Namen jemand eingetippt hat, stehen nicht angekreuzt in der Liste, ein Name, den ein Mensch gewählt hat, wird also nur geändert, wenn Sie das Gerät ankreuzen. Ein Gerät, das schon eine Nummer seines Musters trägt, behält diese Nummer. Zum Anwenden der Regeln brauchen Sie die Berechtigung, die Benennungsregeln zu bearbeiten und jedes Netzwerkgerät im Projekt zu bearbeiten.

### Automatisch importieren mit Regeln für den automatischen Import

Jeden Scan von Hand zu prüfen, skaliert nicht über die ersten paar Subnetze hinaus. Unter **Netzwerk → Regeln → Regeln für automatischen Import** schreiben Sie den Import einmal fest: Eine Regel sagt, welche erkannten Hosts sie übernimmt (einen IP-Bereich und optionale Muster für Systemname, Beschreibung und `sysObjectID`) und optional, welche Monitor-Vorlage und welche [OID-Erfassungsvorlage](#oid-erfassungsvorlagen) die importierten Geräte bekommen. Der Monitor einer Netzwerkgerät-Vorlage wertet die Abfragen jedes Geräts aus, der Monitor einer Ping-, IP-, Port- oder NTP-Vorlage prüft die eigene Adresse jedes Geräts, und der Monitor einer Website-, API- oder SSL-Zertifikat-Vorlage prüft die URL der Vorlage mit der Adresse jedes Geräts als Host. Auch ein Gerät, das das Projekt schon hat, bekommt den Monitor der Vorlage, außer es hat bereits einen: einen Monitor aus derselben Vorlage oder einen derselben Art, der dasselbe prüft, sofern er für das Gerät angelegt wurde, ihm zugeordnet ist, an es gebunden ist oder es überwacht. Ein Monitor einer anderen Art oder ein Netzwerkgerät-Monitor aus einer anderen oder keiner Vorlage verhindert das nie, sodass ein Gerät nie denselben Monitor zweimal bekommt und nie den verpasst, den die Regel vergibt. Ein Monitor, den die Regel angelegt hat, zählt auch dann weiter, wenn jemand ihn zu einer anderen Vorlage verschiebt oder seine Verknüpfung aufhebt, sodass die Regel ihn nie wieder anlegt. Eine als Ausschluss markierte Regel übernimmt nichts und legt gegen die anderen ein Veto ein: So werden Drucker und Telefone aus einer breiten Subnetzregel herausgenommen.

Wird eine Regel auf eine andere Vorlage derselben Art umgestellt, bietet ihr Formular an, die Monitore ihrer Geräte zuerst dorthin zu verschieben, und das ist die empfohlene Wahl. Die übrigen Änderungen der Regel werden sofort gespeichert, die Monitore ziehen auf dem Server um und behalten dabei jeweils Namen, Verlauf, Beschriftungen, Eigentümer und Vorfälle, und die Regel verwendet die neue Vorlage, sobald jeder von ihnen darauf ist, sodass sie keinem Gerät einen zweiten Monitor gibt. Die Seite zeigt den Fortschritt des Verschiebens, mit **Stoppen** und **Wiederholen**. **Ohne Verschieben speichern** stellt die Regel sofort auf die neue Vorlage um und lässt die Monitore, wie sie sind: Jedes Gerät behält seinen Monitor und bekommt den der neuen Vorlage daneben.

Das **Prüfintervall** einer Regel legt fest, wie oft die Sonde des Scans jedes Gerät abfragt, das die Regel importiert, so wie das **Prüfintervall** beim Import aus **Ergebnisse prüfen**; leer bleibt es bei alle 5 Minuten. Eine Regel mit **Reine Ping-Hosts einbeziehen** importiert auch Hosts, die nur auf Ping geantwortet haben, darunter jeden Host, den ein [ICMP-Scan](#icmp-scans) findet, und gibt auch ihnen ihre Monitorvorlage: Die Sonde pingt sie an, also wirken die Prüfungen der Vorlage darauf, ob ein Gerät erreichbar ist, und auf die Traps, die es sendet, sofort, und ihre Prüfungen, die einen SNMP-Walk lesen, sobald das Gerät Anmeldedaten hat.

Regeln haben keinen eigenen Zeitplan und brauchen keinen. Aktivierte Regeln laufen von selbst gegen die Ergebnisse jedes Scans, sobald sie eintreffen, einschließlich der Teilergebnisse, die ein langer Scan hochlädt, während er noch läuft, Hosts werden also innerhalb einer Minute nach ihrem Fund importiert statt am Ende des Bereichs. Schalten Sie bei einem Erkennungsscan **Diesen Scan wiederholen** ein, und das Paar wird zu einer dauerhaften Einrichtung: Der Scan durchsucht seinen Bereich in Ihrem Intervall erneut, und jeder neue Host, den er findet, wird importiert, ohne dass jemand etwas drückt.

Das Speichern einer Regel wendet sie auch auf Ergebnisse an, die das Projekt bereits hat: Eine Regel, die Sie heute schreiben oder aktivieren, erreicht innerhalb etwa einer Minute Hosts, die in den letzten 24 Stunden erkannt wurden, eine Regel, die nach einem Scan geschrieben wird, wartet also nicht darauf, dass der Scan erneut läuft. Ältere Ergebnisse bleiben unberührt, weil der Import eines im letzten Monat erkannten Bestands eine Entscheidung ist und keine Nebenwirkung des Speicherns einer Regel. Um zu importieren, was ein Bereich heute enthält, klicken Sie bei seinem Scan auf **Erneut ausführen**: Die neuen Ergebnisse sind frisch, und die Regeln importieren sie innerhalb einer Minute, nachdem sie eintreffen. Um die alten Ergebnisse so zu importieren, wie sie sind, verwenden Sie die zwei Schaltflächen einer Regel, die jeden Scan des Projekts erreichen, wie alt er auch ist:

- **Probelauf** wertet jeden abgeschlossenen Scan aus und meldet, was die Regel importieren und überwachen würde. Nichts wird geschrieben, es ist also der sichere Weg zu sehen, was eine Regel übernehmen würde, bevor Sie sie auf einem laufenden Bestand aktivieren. Auch eine deaktivierte Regel kann einen Probelauf machen; nur ein echter Lauf braucht sie aktiviert, weshalb eine im Dashboard angelegte Regel mit **Aktiviert** aus beginnt: Probelauf machen, dann einschalten.
- **Regel ausführen** macht dieselbe Auswertung und führt den Import aus.

**Wer eine Regel ausführen darf.** Ein Lauf erreicht jeden Scan des Projekts, das Drücken von **Probelauf** oder **Regel ausführen** braucht also Berechtigungen, die das ganze Projekt erreichen: die Berechtigung, die Regel zu bearbeiten, Netzwerkgeräte anzulegen und - wenn die Regel eine Monitor-Vorlage hat - Monitore anzulegen, jeweils auf alle Ressourcen des Projekts bezogen. Eine auf Beschriftungen oder auf eigene Geräte beschränkte Berechtigung genügt nicht, und eine Sperre eines Teams mit Beschriftungen auf das Anlegen von Geräten oder Monitoren lehnt den Lauf ab. **Jetzt ausführen** einer Standortzuweisungs- oder Gerätebeschriftungsregel braucht die Berechtigung, die Regel zu bearbeiten und Netzwerkgeräte zu bearbeiten, ebenso auf das ganze Projekt bezogen (siehe [Regeln auf bestehende Ressourcen anwenden](/docs/configuration/run-rules-now#bevor-sie-beginnen), wo jede Berechtigung genannt wird).

Große Bestände werden in abgemessenen Stapeln importiert. Das Anlegen eines Geräts oder eines Monitors durchläuft die ganze Verarbeitung — Standortzuweisung, Eigentümer, Beschriftungen und bei Monitoren Tarif, Status und Statusseiten —, ein Lauf legt also jeweils einige Hundert von jedem an statt Zehntausende auf einmal. Ein Druck auf **Regel ausführen** treibt so viele Stapel an, wie der Bestand braucht, und meldet die Summe, ein Scan von 900 Routern ist also ein Druck. Wenn ein Lauf mit offener Arbeit stoppt, sagt der Bericht genau, wie viel („Stopped at the run cap with 409 active monitors still to create“), und ein erneuter Druck setzt fort: Bereits importierte Hosts und bereits angelegte Monitore werden übersprungen, ein erneuter Lauf fügt also nie doppelt hinzu.

Geräte und Monitore sind getrennte Arbeit mit getrennten Grenzen: Eine Regel, die eine Monitor-Vorlage bekommt, nachdem ihre Geräte importiert wurden, legt gar keine Geräte an, nur Monitore, und ihr Bericht sagt das.

### ICMP-Scans

Mit **ICMP (Ping)** als **Scanmethode**, mit der ein neuer Scan beginnt, ist ein Scan ein einfacher ICMP-Scan: Er pingt jede Adresse im Bereich an, meldet die, die geantwortet haben, und sendet überhaupt kein SNMP-Paket. Das Formular hat keinen Schritt SNMP-Anmeldedaten, es ist also eine Seite mit **Scan starten** darauf, und keine Version, kein Community-String und keine v3-Anmeldedaten werden abgefragt oder im Scan gespeichert.

Sie können die Methode später über **Bearbeiten** des Scans ändern. Eine geänderte Methode führt den Scan erneut aus: Die Hosts, die sein letzter Lauf gefunden hat, werden gelöscht, und Geräte, die Sie bereits importiert haben, bleiben, wie sie sind.

Greifen Sie zu einem, wenn:

- Sie keine SNMP-Anmeldedaten für den Bereich haben: ein Labor, ein Mandantennetz, ein geerbtes Subnetz. Ein ICMP-Scan sagt Ihnen, was dort lebt, ohne dass Sie zuerst einen Community-String raten.
- Sie eine Inventurrunde statt einer Identitätsprüfung wollen: was in diesem Bereich antwortet, nicht welches Modell es ist. Er ist auch der schnellere der beiden, weil er die SNMP-Prüfung und ihre Zeitüberschreitung pro Host bei Hosts überspringt, die auf Ping antworten, aber nicht per SNMP mit Ihnen sprechen.

Zwei Dinge, die Sie vor einem Lauf wissen sollten:

- Die Sonde braucht eine Laufzeit, die ICMP erlaubt. Der Scan pingt mit `fping`, einem Prozess für Tausende von Adressen, und gibt jeder Adresse die zwei Echos im Abstand von einer Sekunde, die ihr auch `ping` geben würde. Fehlt `fping` oder schlägt es fehl, führt der Scan stattdessen für jede Adresse einmal das `ping` des Betriebssystems aus, was die Sonde mehr CPU kostet. Beide brauchen die Capability `NET_RAW` oder einen `net.ipv4.ping_group_range`, der den Benutzer der Sonde einschließt (`fping` ab Version 5.2). Die eigenen Bereitstellungen von OneUptime haben eines von beiden: `docker-compose.base.yml` fügt die Capability hinzu, das Helm-Chart setzt den Bereich, und das Sonden-Image hat beide Programme. Ein Fehler hier bedeutet meist, dass ein gehärteter Kubernetes-`securityContext` die Sonde am Pingen hindert oder ein eigenes Sonden-Image sowohl `fping` als auch `ping` weggelassen hat. Ein ICMP-Scan hat dann nichts mehr zu versuchen und schlägt mit einer Meldung fehl, die das sagt, statt einen leeren Bereich zu melden. Wenn Ping mitten im Lauf nicht mehr funktioniert, behält der Scan die Hosts, die er schon bestätigt hat, und sagt, dass der Bereich nicht vollständig geprüft wurde.
- Alles, was er findet, wird als sondenabgefragtes Gerät ohne Anmeldedaten importiert und ab der ersten Abfrage von der Sonde des Scans angepingt. Fügen Sie Anmeldedaten hinzu, auf dem Gerät oder als Profil auf ihm oder seinem Standort, wann immer Sie sie haben, und die Sonde beginnt, das Gerät auch abzufragen.

Ein ICMP-Scan findet nur Hosts, die auf ICMP-Echo antworten. Hosts, die Ping verwerfen (Windows-Hosts standardmäßig, und oft Management-VLANs), bleiben für ihn unsichtbar, auch wenn sie auf SNMP antworten. Ein SNMP-Scan deckt diesen Fall ab: Wenn sein Ping-Durchgang überhaupt keinen SNMP-Antwortenden findet, geht er zurück und fragt auch die stillen Adressen per SNMP. Wenn Sie also verwaltete Geräte in einem Bereich erwarten und ein ICMP-Scan leer zurückkommt, stellen Sie seine **Scanmethode** auf **SNMP** um.

## Warnungen

Die Abfrage liefert Status, Inventar und Diagramme. Vorfälle, Warnungen und Benachrichtigungen brauchen einen Monitor, und es gibt zwei Wege zu einem: eine Warnungsrichtlinie, die auf jedem Gerät einer Menge einen Monitor hält, oder einen Monitor, den Sie für ein Gerät anlegen.

### Warnungsrichtlinien

Unter **Netzwerk → Einstellungen → Warnungsrichtlinien** werden die Warnungen einer Flotte einmal festgeschrieben. Eine Richtlinie sagt, welche Geräte (ein Geltungsbereich aus Standorten, Geräterollen und Beschriftungen) und wofür sie gewarnt werden (eine Netzwerkgerät-Monitor-Vorlage), sodass „jeder Lager-Switch löst einen Vorfall aus, wenn er unerreichbar wird“ eine Zeile ist statt zweihundert Monitore.

```mermaid title="Was eine Warnungsrichtlinie pflegt"
flowchart TB
    Scope["Geltungsbereich: Standorte,<br/>Rollen und Beschriftungen"]
    Template["Netzwerkgerät-<br/>Monitor-Vorlage"]
    Match["Jedes sondenabgefragte Gerät,<br/>das zum Geltungsbereich passt"]
    Monitors["Ein Monitor pro Gerät,<br/>nach ihm benannt"]
    Alerts["Vorfälle und Warnungen"]
    Scope --> Match
    Match --> Monitors
    Template --> Monitors
    Monitors -->|"Kriterium erfüllt"| Alerts
```

OneUptime hält dann pro passendem Gerät einen Netzwerkgerät-Monitor, aus der Vorlage erstellt, während Geräte hinzukommen, zwischen Standorten wandern, neu beschriftet, archiviert und entfernt werden; der zweihundertunderste Switch ist in dem Moment abgedeckt, in dem er erkannt wird. Eine Änderung an wenigen Geräten wird sofort angewendet, und eine Durchsicht alle fünf Minuten zieht größere Änderungen nach, etwa das Verschieben von tausend Geräten in einen Standort.

- **Geltungsbereich** ist UND über die Arten und ODER innerhalb einer Art: Ein Gerät muss zu den Standorten und den Rollen und den Beschriftungen passen, wobei „in Standort A oder Standort B“ von jedem der beiden erfüllt wird. Eine leere Art passt auf alles, eine Richtlinie mit allen Arten leer deckt also jedes Gerät des Projekts ab, und die Tabelle schreibt **Alle Geräte** daneben.
- Abgedeckt sind nur sondenabgefragte Geräte, die eine Sonde haben. Ein Gerät mit der Überschreibung mit gebundenem Monitor hat schon einen eigenen Monitor, und ein archiviertes Gerät bleibt unberührt.
- Bereitgestellte Monitore werden nach dem Gerät benannt und mit der Vorlage synchron gehalten: Ändern Sie die Kriterien der Vorlage, und jeder Monitor folgt; ändern Sie einen bereitgestellten Monitor von Hand, und die nächste Synchronisierung überschreibt es. Das Deaktivieren einer Richtlinie legt ihre Monitore still, ohne sie zu löschen; das Löschen einer Richtlinie löscht die Monitore, die sie bereitgestellt hat.
- Was jemand von Hand ein- oder ausschaltet, bleibt so. Ein bereitgestellter Monitor, den jemand ausgeschaltet hat, bleibt aus, bis ihn jemand wieder einschaltet, was sich auch an der Richtlinie oder am Gerät ändert: Wird eine deaktivierte Richtlinie wieder aktiviert, schaltet das nur die Monitore ein, die ihr Deaktivieren ausgeschaltet hat. Einer, den jemand einschaltet, während die Richtlinie deaktiviert ist, läuft weiter.
- Verschiebt jemand einen bereitgestellten Monitor zu einer anderen Vorlage oder hebt seine Verknüpfung mit der Vorlage der Richtlinie auf, gehört er von da an Ihnen: Die Richtlinie gibt ihn frei, ersetzt oder löscht ihn nie und gibt seinem Gerät keinen anderen Monitor. Siehe [Monitorvorlagen](/docs/monitor/monitor-templates).
- Wird eine Richtlinie auf eine andere Vorlage umgestellt, ziehen ihre Monitore dorthin um, statt ersetzt zu werden. Vor dem Speichern sagt das Formular, wie viele Monitore umziehen: Jeder übernimmt Kriterien, Intervall und Sondenübereinstimmung der neuen Vorlage, behält Namen, Verlauf, Beschriftungen, Eigentümer und Vorfälle und gehört weiter zur Richtlinie. Das Verschieben läuft auf dem Server, sein Fortschritt steht auf der Seite, und ein Monitor, den jemand inzwischen verschoben oder getrennt hat, bleibt, wie er ihn eingerichtet hat.
- Eine Vorlage kann nur eine Richtlinie tragen und kann nicht gleichzeitig von einer Regel für den automatischen Import gewählt werden, weil ein bereitgestellter Monitor zu einem Gerät und einer Vorlage gehört. Das Formular lehnt solche Auswahlen mit einem Satz ab. Eine Richtlinie überdauert ihre Vorlage: Sie behält Namen und Geltungsbereich, stellt nichts bereit, bis eine andere Vorlage gewählt wird, und erscheint in der Tabelle ohne Vorlage.

> [!IMPORTANT]
> Jeder Monitor, den eine Richtlinie bereitstellt, zählt für Ihren Tarif. Eine Richtlinie über einen großen Bestand bedeutet viele Monitore aus einem Speichern, deshalb nennt die Bestätigung der empfohlenen Richtlinie die Zahl der Geräte des Projekts, bevor sie etwas anlegt.

Die Spalte **Abgedeckte Geräte** der Tabelle zeigt **Noch nicht gezählt** bis zur ersten Synchronisierung der Richtlinie, und **Letzte Synchronisierung** sagt, wann das war oder warum es fehlgeschlagen ist.

Solange es keine Richtlinien gibt, bietet die Seite **Empfohlene Richtlinie erstellen** an: eine Monitor-Vorlage **Network device alert pack (recommended)**, die das [empfohlene Warnungspaket](#empfohlenes-warnungspaket) trägt, und eine Richtlinie **Alert on every device**, die sie auf das ganze Projekt anwendet. Die Vorlage wird über eine Markierung in ihrer Beschreibung wiedergefunden, die Aktion legt also nie eine zweite Kopie an, und sie ist eine Monitor-Vorlage, die Sie auch für selbst angelegte Monitore verwenden können. Grenzen Sie den Geltungsbereich der Richtlinie danach ein, wenn das ganze Projekt zu viel ist.

### Ein Gerät nach dem anderen

Öffnen Sie die Seite des Geräts und klicken Sie auf **Monitor erstellen** in der Karte **Monitore, die für dieses Gerät warnen**. Das Monitorformular öffnet sich mit dem Typ Netzwerkgerät und dem gewählten Gerät, und das [empfohlene Warnungspaket](#empfohlenes-warnungspaket) ist ausgefüllt: Prüfen Sie es, legen Sie Schweregrade und Bereitschaftsrichtlinien fest und speichern Sie.

Die meisten Switches, Router, Firewalls und Drucker bieten auf ihrer eigenen Adresse auch eine Weboberfläche. **Weboberfläche überwachen** in derselben Karte öffnet dafür einen **Website**-Monitor: `https://` auf der Adresse des Geräts, mit eingeschaltetem **Selbstsignierte Zertifikate zulassen**, da die Weboberfläche eines Geräts fast immer ein solches hat, geprüft von der eigenen Sonde des Geräts und nach dem Gerät benannt. Ändern Sie die URL, wenn die Oberfläche über `http`, auf einem anderen Port oder unter einem Pfad antwortet, und speichern Sie dann. Die Karte führt den Monitor, solange sein Name den Namen des Geräts enthält und seine URL auf der Adresse des Geräts liegt; am Status des Geräts ändert er nichts.

Um einen stattdessen unter **Monitore** anzulegen:

1. Gehen Sie zu **Monitore** und klicken Sie auf **Monitor erstellen**.
2. Wählen Sie **Netzwerkgerät** als Monitortyp.
3. Wählen Sie das Netzwerkgerät, für das gewarnt werden soll. Alles über das Erfassen von Daten — Hostname, Anmeldedaten, Zeitplan, Schnittstellen-Walks, Integritäts-OIDs — kommt vom Gerät; der Monitor wählt nur über seine Kriterien, wofür gewarnt wird.

Ein Netzwerkgerät-Monitor hat kein eigenes Intervall: Er wird jedes Mal ausgewertet, wenn die Abfrageergebnisse des Geräts eintreffen, und jedes Mal, wenn ein Trap vom Gerät eintrifft.

Wenn die Abfragen ausbleiben, wird der Monitor trotzdem ausgewertet. Sobald ein Gerät drei Abfrageintervalle lang, mindestens aber zehn Minuten, nicht abgefragt wurde, werden seine Monitore einmal pro Ausbleiben der Abfragen wie eine Abfrage ausgewertet, die das Gerät nicht erreichen konnte (eine Prüfung läuft alle fünf Minuten): Ein Kriterium, das auf **SNMP-Gerät ist online** oder **Gerät ist erreichbar (ICMP)** gleich False passt, etwa **Device unreachable**, löst aus, und der Vorfall nennt den Grund, warum keine Abfrage kam, zum Beispiel dass die Sonde ausgefallen ist oder das Gerät keine Sonde hat. Ein Gerät mit ausgeschalteter Abfrage oder mit der [Überschreibung mit gebundenem Monitor](#die-überschreibung-mit-gebundenem-monitor) bleibt unberührt. Die nächste Abfrage wertet den Monitor wie gewohnt aus. Eine Sonde im Rückstand ist aber kein ausgefallenes Gerät: Sie fragt die Geräte, die am längsten gewartet haben, zuerst ab, und die übrigen warten, bis sie an der Reihe sind. Solange die Sonde eines Geräts verbunden und im Rückstand ist, darf das Gerät deshalb so viel länger ohne Abfrage bleiben, wie die Sonde im Rückstand ist, plus fünf Minuten. Ist die Sonde 20 Minuten im Rückstand, hat ein Gerät, das alle 5 Minuten abgefragt wird, 40 Minuten. Bis dahin behalten seine Monitore den Status ihrer letzten Abfrage und alarmieren niemanden, und die Abfrage, die das Gerät erreicht, wertet sie aus, sodass ein ausgefallenes Gerät erst dann seinen Vorfall öffnet. Ein Gerät, das länger ohne Abfrage bleibt, als der Rückstand seiner Sonde erklärt, wird als nicht erreichbar ausgewertet, und der Vorfall sagt, dass der Rückstand die Wartezeit nicht erklärt. Wenn eine Sonde zum ersten Mal die Monitore ihrer Geräte zurückhält, während sie im Rückstand ist, werden ihre Eigentümer, oder die Projektinhaber, wenn sie keine hat, einmal benachrichtigt, wie wenn sie getrennt wird, mit der Angabe, wie weit sie im Rückstand ist und wie viele ihrer Geräte warten. Um jemanden zu alarmieren, sobald eine Sonde in Rückstand gerät, verwenden Sie einen Sondenstatus-Monitor. Eine getrennte Sonde ist nicht im Rückstand: Ihre Geräte werden nach drei Abfrageintervallen als nicht erreichbar ausgewertet, wie oben beschrieben.

Ein Monitor, den Sie für ein Gerät anlegen, ist diesem Gerät zugeordnet: einer, den Sie über die Karte erstellen, und einer, den Sie unter **Monitore** für die Adresse eines Geräts erstellen, das seine Sonden kennen, so ermittelt wie bei den Hosts eines Scans: ein Gerät, das sie abfragen, sonst das eine mit dieser Adresse an einem Standort, an dem sie Geräte abfragen oder Standardsonde sind. Sonden, die nichts abfragen und an keinem Standort Standardsonde sind, ordnen ihn nur einem Gerät ohne Standort zu, das als einziges im Projekt die Adresse hat, sodass ein Monitor nie auf Verdacht dem Gerät eines anderen Standorts zugeordnet wird. In allen anderen Fällen wählen Sie das Gerät im Formular im Feld **Netzwerkgerät** unter **Weitere Felder** aus, oder ändern Sie es später in der Karte **Details** des Monitors. **Bestehenden Monitor hinzufügen** in der Karte des Geräts ordnet ihm einen Monitor zu, den Sie früher angelegt haben. Ein zugeordneter Monitor wird auf den Seiten des Geräts aufgeführt, was er auslöst, wird mit dem Gerät verknüpft, und ein Import oder eine Regel für automatischen Import zählt ihn mit, sodass das Gerät nie einen zweiten Monitor derselben Art bekommt. **Entfernen** in der Zeile eines zugeordneten Monitors hebt die Zuordnung nach Ihrer Bestätigung auf: Er wird nicht mehr beim Gerät aufgeführt, was er ab dann auslöst, wird nicht mit dem Gerät verknüpft, und Importe und Regeln für automatischen Import zählen ihn nicht mehr mit. Der Monitor selbst prüft unverändert weiter. Ein Monitor, den das Gerät aus einem anderen Grund aufführt, etwa einer, den ein Import für es angelegt hat, oder der Monitor, an den es gebunden ist, hat kein **Entfernen**. Ändern sich die Sonden eines Monitors, ermittelt OneUptime seine Zuordnung auf dieselbe Weise neu. Ein Monitor, der keinem Gerät zugeordnet ist, wird dem Gerät zugeordnet, das seine Sonden nun sehen. Eine Zuordnung, die OneUptime vorgenommen hat, wechselt zu diesem Gerät oder wird aufgehoben, wenn sie keines sehen oder zwei nicht unterscheiden können. Eine Zuordnung, die Sie festgelegt oder aufgehoben haben, bleibt, wie Sie sie hinterlassen haben, ebenso eine, die entstand, bevor OneUptime festhielt, wer sie festgelegt hat. Jede Änderung wird im Feed des Monitors vermerkt. Unter den Monitoren des Geräts listet seine Karte die Monitore auf, die seine Adresse prüfen, aber keinem Gerät zugeordnet sind. **Hinzufügen** ordnet einen zu, dessen Sonden dieses Gerät sehen. Einer, dessen Sonden es nicht von einem anderen Gerät mit der Adresse unterscheiden können oder die kein Gerät abfragen und an keinem Standort Standardsonde sind, sagt, warum, und nennt die anderen Geräte: Wenn er dieses Gerät prüft, ordnen Sie ihn mit **Bestehenden Monitor hinzufügen** zu.

### Vorfälle und Warnungen eines Geräts

Ein Vorfall oder eine Warnung kann ein Netzwerkgerät betreffen. Wählen Sie das Gerät unter **Andere betroffene Ressourcen**, wenn Sie einen Vorfall melden oder eine Warnung erstellen, oder lassen Sie es von einem Monitor verknüpfen: Was ein Monitor auslöst, wird mit dem Gerät verknüpft, über das er berichtet – dem Gerät, das ein Netzwerkgerät-Monitor überwacht, dem Gerät, an das der Monitor gebunden ist, dem Gerät, für das ein Discovery-Import den Monitor angelegt hat, und dem Gerät, dem ein von Ihnen angelegter Monitor zugeordnet ist.

Die Seiten **Vorfälle** und **Warnungen** des Geräts, unter **Aktivität** in seinem Menü, listen auf, was mit ihm verknüpft ist, und das Menü und die Übersicht des Geräts zählen die offenen. **Vorfall melden** und **Warnung erstellen** auf diesen Seiten beginnen mit dem ausgewählten Gerät.

### Standardwerte für benutzerdefinierte Felder

Wenn Ihr Projekt benutzerdefinierte Monitorfelder definiert — Hersteller, Konfigurationselement, zuständiger Dienst, was immer Ihre CMDB braucht —, kann eine Monitor-Vorlage sie ausfüllen. Öffnen Sie die Vorlage unter **Monitore → Einstellungen → Vorlagen** und legen Sie ihre **Standardwerte für benutzerdefinierte Felder** fest.

Jeder danach aus dieser Vorlage erstellte Monitor trägt diese Werte: die, die Sie mit **Überwachung aus Vorlage erstellen** anlegen, und die, die eine Regel für den automatischen Import oder eine Warnungsrichtlinie anlegt, wenn ein [Erkennungsscan](#geräte-mit-einem-netzwerkscan-erkennen) tausend Geräte auf einmal hereinbringt.

- Ein Feld, das in der Vorlage leer bleibt, ist kein Standardwert: Jeder Monitor beantwortet es weiter selbst, eine Vorlage kann also den Hersteller für eine Switch-Flotte vorgeben, während das Konfigurationselement pro Gerät bleibt.
- Standardwerte gelten beim Anlegen eines Monitors, nicht für bereits bestehende Monitore. **Benutzerdefinierte Felder mit verknüpften Monitoren synchronisieren** in derselben Karte überträgt sie auf die bestehenden Monitore. Es überschreibt die Felder, für die die Vorlage Standardwerte hat, auch von Hand eingegebene Werte, und seine Bestätigung nennt diese Felder vorher; Felder, die die Vorlage leer lässt, werden nie angefasst.

Ein einfaches **Aus Vorlage synchronisieren** lässt benutzerdefinierte Felder unberührt: Das Übertragen von Kriterien oder eines Intervalls schreibt nie die Werte auf Ihren Monitoren um.

## Überwachungskriterien

Kriterien prüfen jedes Abfrageergebnis und jeden Trap und eröffnen Vorfälle oder Warnungen.

### Verfügbare Filtertypen

| Filtertyp | Was er prüft | Bei einer reinen Ping-Abfrage |
| --- | --- | --- |
| SNMP Device Is Online | Ob das Gerät erreichbar ist, per Ping oder SNMP: dasselbe Urteil wie sein Status. Anders als der Name vermuten lässt, ist ein Gerät, das auf Ping antwortet, online, auch wenn sein SNMP fehlschlägt. | Ausgewertet |
| Device Is Reachable (ICMP) | Ob das Gerät bei dieser Abfrage auf den Ping seiner Sonde geantwortet hat, unabhängig davon, was SNMP tat. | Ausgewertet |
| ICMP Response Time (in ms) | Die durchschnittliche Round-Trip-Zeit des Pings der Abfrage. Kein Urteil bei einer Abfrage, deren Ping kein Echo zurückbekam. | Ausgewertet |
| ICMP Packet Loss (in %) | Der Anteil der Echos des Pings, auf die das Gerät nicht geantwortet hat. | Ausgewertet |
| SNMP Walk Is Succeeding | Ob der letzte SNMP-Walk erfolgreich war. Falsch ist der Zustand „SNMP schlägt fehl“: erreichbar, aber Schnittstellen und Inventar werden nicht mehr aktualisiert. | Nicht ausgewertet |
| SNMP Response Time (in ms) | Die Antwortzeit des Walks in Millisekunden, nie die des Pings. | Nicht ausgewertet |
| SNMP OID Value | Der Wert, den eine OID zurückgegeben hat. | Nicht ausgewertet |
| SNMP OID Exists | Ob eine OID einen Wert zurückgibt. | Nicht ausgewertet |
| SNMP OID Rate (per second) | Wie schnell eine Zähler-OID seit der vorigen Abfrage pro Sekunde gewachsen ist: Ein Zähler wächst nur, warnen Sie also darauf, nicht auf seinen Wert. Kein Ergebnis, bevor sie zweimal gelesen wurde. | Nicht ausgewertet |
| SNMP Interface Is Down | Wahr, wenn eine administrativ aktivierte Schnittstelle betrieblich ausgefallen ist oder wenn das Gerät die im Kriterium genannte Schnittstelle nicht mehr aufführt. | Nicht ausgewertet |
| SNMP Interface Utilization (in %) | Die Verbindungsauslastung der am stärksten belasteten Schnittstelle. | Nicht ausgewertet |
| SNMP Interface Errors (per second) | Die Fehlerrate der schlechtesten Schnittstelle. | Nicht ausgewertet |
| SNMP Fibre Channel Counter (per second) | Ein Fibre-Channel-Zähler der Ports eines SAN-Switches — CRC-Fehler, verworfene Frames, Credit-Verlust und die übrigen — pro Sekunde, am schlechtesten Port im Bereich; `*` löst eine Warnung pro Port aus. | Nicht ausgewertet |
| SNMP Transceiver Not Detected | Wahr, wenn ein Port, der eine Optik hatte, zwei Abfragen in Folge keine gemeldet hat, während der Port aktiviert ist. | Nicht ausgewertet |
| SNMP Transceiver Past Alarm Threshold | Wahr, wenn ein Messwert einer Optik auf oder über einem Alarmschwellenwert liegt, den das Gerät meldet, oder das Gerät einen Signalverlust oder einen Senderfehler meldet. | Nicht ausgewertet |
| SNMP Transceiver Past Warning Threshold | Dasselbe für die Warnschwellenwerte; eine Optik über einem Alarmschwellenwert zählt ebenfalls. | Nicht ausgewertet |
| SNMP Transceiver RX Power Drop (in dB) | Wie weit die Empfangsleistung einer Optik unter ihrem besten Tagesdurchschnitt der letzten 30 Tage liegt. | Nicht ausgewertet |
| SNMP Transceiver Reading | Ein Messwert — RX- oder TX-Leistung (dBm), Temperatur (°C), Versorgungsspannung (V) oder Bias-Strom (mA) — gegen einen eigenen Wert, für Geräte, die keine Schwellenwerte melden. Erfüllt, wenn irgendeine Lane irgendeiner Optik im Geltungsbereich passt. | Nicht ausgewertet |
| SNMP Table Value | Eine Spalte einer [SNMP-Tabelle](#snmp-tabellen), Zeile für Zeile. Erfüllt, wenn irgendeine Zeile im Geltungsbereich passt; Row `*` löst eine Warnung pro Zeile aus. | Nicht ausgewertet |
| SNMP Table Row Is Unhealthy | Wahr, wenn eine Zeile im Geltungsbereich einen Status außerhalb der gesunden Werte ihrer Spalte hat. Row `*` löst eine Warnung pro Zeile aus. | Nicht ausgewertet |
| SNMP Table Row Count | Wie viele Zeilen eine Tabelle oder die Zeilen im Geltungsbereich hat. | Nicht ausgewertet |
| SNMP Trap Received (Trap OID) | Erfüllt, wenn ein Trap mit der angegebenen OID vom Gerät eintrifft. | Von Traps ausgelöst |
| SNMP Trap Varbind Value | Die Werte, die ein Trap trägt, oder ein Varbind davon. | Von Traps ausgelöst |

Bei einer Abfrage ohne Walk liefern die als „Nicht ausgewertet“ markierten Kriterien kein Urteil statt eines fehlschlagenden. Ein Kriterium, das bei zu hoher SNMP-Antwortzeit einen Vorfall eröffnet, kann bei einem nur angepingten Gerät nicht auslösen, ein nur angepingtes Gerät mit Walk-basierten Kriterien löst also nie einen Fehlalarm aus. Auch eine Abfrage, die die Schnittstellen oder eine Tabelle des Geräts nicht lesen konnte oder über SNMP keine Antwort bekam, liefert dazu kein Urteil: Ein dafür offener Vorfall bleibt offen, bis eine Abfrage sie wieder liest.

Die ICMP-Prüfungen lesen den Ping, den jede Abfrage ohnehin von der Sonde des Geräts aus sendet, neben seinem SNMP-Walk, und brauchen daher weder einen Ping-Monitor noch ein Update der Sonde. Sie können über einen Zeitraum beurteilt werden, wie die Prüfungen der Antwortzeit. Eine Abfrage von einer Sonde, die zu alt zum Pingen ist, liefert für sie kein Urteil.

Die Schnittstellenprüfungen brauchen **Schnittstellen abfragen** an in den Abfrageeinstellungen des Geräts, was standardmäßig der Fall ist. Die OID-Prüfungen lesen die konfigurierten Integritäts-OIDs des Geräts. Administrativ deaktivierte Schnittstellen sind absichtlich aus und zählen nie als Fehler.

**SNMP-Schnittstellenauslastung (in %)** nimmt auch **Anomal hoch**, **Anomal niedrig** und **Anomal**, mit **Empfindlichkeit** und **Baseline-Fenster** wie bei der [Metriken-Überwachung](/docs/monitor/metrics-monitor). Jede Schnittstelle im Geltungsbereich wird mit ihrer eigenen Auslastung zur selben Stunde der Woche an früheren Tagen verglichen, so wie dieser Schritt des Monitors sie abgefragt hat, eine Backup-Leitung, die jede Nacht voll ausgelastet ist, wird also an ihren eigenen Nächten gemessen, nicht an den ruhigen Ports daneben. Der Vorfall oder die Warnung nennt die Schnittstelle, die am weitesten außerhalb ihres Bereichs liegt, und wie viele weitere außerhalb ihres eigenen liegen. Eine Schnittstelle lernt noch und löst nichts aus, solange diese Stunde der Woche keine zwei Wochen ihres Verlaufs hat.

Auslastung, die abgefragt wurde, bevor jeder Schritt seinen eigenen Verlauf bekam, gehört zu keinem Schritt. Ein Monitor mit einem Schritt liest sie als seine eigene und muss daher nicht neu lernen; ein Monitor mit mehreren Schritten lässt sie aus, und jeder Schritt lernt aus seinen eigenen Abfragen. Der Verlauf einer Schnittstelle reicht so weit zurück, wie Monitormetriken aufbewahrt werden: 30 Tage, sofern eine selbst gehostete Installation das nicht ändert. Werden sie kürzer als zwei Wochen aufbewahrt, vergleicht ein Monitor mit einem Schritt jede Schnittstelle mit dem Bereich all seiner Schnittstellen zusammen, und ein Monitor mit mehreren Schritten lernt weiter.

Kriterien für SNMP-Tabellen wählen eine Tabelle, eine Spalte (für SNMP Table Value) und einen Zeilenbereich. Leer beurteilt jede Zeile als eine kombinierte Warnung; `*` löst für jede Zeile eine eigene Warnung aus, die sich jeweils selbst auflöst und nach ihrer Zeile benannt ist; alles andere nennt eine Zeile nach Name oder Index. Zahlen werden als Zahlen verglichen, und Text sowohl mit dem Rohwert als auch mit seiner Bezeichnung, Ungleich `active` und Ungleich `1` erkennen also beide einen ausgefallenen Sophos-Tunnel. Eine Tabelle, deren Walk bei dieser Abfrage fehlgeschlagen ist, wird nicht ausgewertet, statt als leer gelesen zu werden, und Tabellenkriterien beurteilen nur den aktuellen Walk, keinen Zeitraum.

Transceiver-Kriterien haben einen Geltungsbereich wie die Schnittstellenprüfungen: leer beurteilt jede Optik als eine kombinierte Warnung, `*` löst für jeden Port mit Optik eine eigene Warnung aus (die sich jeweils selbst auflöst und nach ihrem Port benannt ist), und alles andere nennt einen Port nach Name oder Alias. Sie beurteilen die [Transceiver](#transceiver) des Geräts zum Stand dieser Abfrage, die ihre Geschichte schon mitbringen — wie viele Abfragen eine Optik gefehlt hat, einen Monat Empfangsleistung —, sie werden also auch nicht über einen Zeitraum ausgewertet. Eine Abfrage, deren Transceiver-Lesen fehlgeschlagen ist, lässt sie das letzte gute Lesen beurteilen, eine offene Warnung löst sich also nicht bei einer Abfrage auf, die nicht nachsehen konnte.

### Die Kriterien eines neuen Monitors

Ein neuer Netzwerkgerät-Monitor beginnt mit drei Kriterien. Sie werden der Reihe nach geprüft, und das erste, das zutrifft, setzt den Status des Monitors:

| Kriterium | Trifft zu, wenn | Status | Löst aus |
| --- | --- | --- | --- |
| Offline | Das Gerät antwortet weder auf Ping noch auf SNMP: **SNMP-Gerät ist online** steht auf Falsch. | Offline | Einen Vorfall |
| SNMP schlägt fehl | Das Gerät antwortet auf Ping, **Gerät ist erreichbar (ICMP)** steht auf Wahr, während sein Walk fehlschlägt, **SNMP-Walk ist erfolgreich** steht auf Falsch. | Online | Eine Warnung, mit dem Warn-Schweregrad des Projekts |
| Online | Das Gerät antwortet auf Ping oder SNMP. | Online | Nichts |

Dass SNMP fehlschlägt, heißt nicht, dass das Gerät offline ist. Ein geänderter Community-String, ein gestoppter SNMP-Agent oder eine ACL stoppt den Walk auf jedem betroffenen Gerät, während jedes davon weiter auf Ping antwortet und Verkehr weiterleitet. Ein Problem mit den Anmeldedaten auf 3.000 Switches ergibt 3.000 Warnungen, die melden, dass SNMP fehlschlägt, und eine einzige Sache, die zu beheben ist, statt 3.000 ausgefallener Geräte auf Ihren Statusseiten. Die Warnung löst sich bei der ersten Abfrage auf, deren Walk gelingt.

Das Kriterium „SNMP schlägt fehl“ setzt den Status selbst auf Online, sodass ein Gerät, das für eine Abfrage offline war und mit weiterhin fehlschlagendem SNMP zurückkam, bei dieser Abfrage Online ist, mit der Warnung.

Offline verlangt, dass beides fehlschlägt, nicht nur der Ping, weil Geräte hinter einer ACL, die ICMP von der Sonde verwirft, weiterhin auf SNMP antworten und erreichbar sind. Wenn jedes Gerät, das Sie überwachen, auf Ping antwortet, können Sie stattdessen **Gerät ist erreichbar (ICMP)** gleich Falsch als Ihr Offline-Kriterium verwenden und Kriterien mit **ICMP-Antwortzeit (in ms)** oder **ICMP-Paketverlust (in %)** für eine langsame oder verlustbehaftete Verbindung hinzufügen. Einem Gerät, das nur angepingt wird, wird nie gemeldet, dass sein SNMP fehlschlägt: Ohne Walk wird dieses Kriterium nicht ausgewertet.

Monitore, die davor erstellt wurden, behalten ihre Kriterien. Um einem davon die neuen Kriterien zu geben, fügen Sie sie im Kriterienformular des Monitors hinzu, oder in der Vorlage, aus der die Monitore erstellt werden, und verwenden Sie dann **Aus Vorlage synchronisieren**.

### Empfohlenes Warnungspaket

Klicken Sie im Kriterienformular auf **Empfohlene Warnungen hinzufügen**, um einen vorgefertigten Satz von Kriterien hinzuzufügen: die Warnungen, die die meisten Netzwerkbetreiber wollen, ohne sie jedes Mal von Hand zu bauen. Das Paket ist ausgefüllt, wenn Sie einen Monitor von der Geräteseite aus anlegen, und es ist das, was die Vorlage der empfohlenen Warnungsrichtlinie trägt.

| Kriterium | Löst aus, wenn | Erzeugt |
| --- | --- | --- |
| Device unreachable | Das Gerät antwortet weder auf Ping noch auf SNMP. | Vorfall |
| SNMP walk failing | Das Gerät antwortet auf Ping, aber sein SNMP-Walk schlägt fehl. Es hält den Monitor online. | Warnung |
| Interface down | Eine administrativ aktivierte Schnittstelle fällt betrieblich aus. | Vorfall |
| Interface saturated | Eine Schnittstelle läuft über 80% Auslastung. | Warnung |
| Interface errors | Eine Schnittstelle protokolliert mehr als 1 Fehler pro Sekunde. | Warnung |
| Transceiver not detected | Eine Optik wird in einem noch aktivierten Port zwei Abfragen in Folge nicht mehr erkannt. | Warnung |
| Transceiver past its alarm threshold | Ein Messwert einer Optik liegt über einem Alarmschwellenwert, den das Gerät meldet, oder das Gerät meldet einen Signalverlust oder einen Senderfehler. | Warnung |
| Transceiver RX power dropping | Eine Optik empfängt mindestens 2 dB weniger Licht als an ihrem besten Tag der letzten 30. | Warnung |

Wenn das Gerät [SNMP-Tabellen](#snmp-tabellen) abfragt, die gesunde Werte deklarieren, fügt das Paket außerdem ein Kriterium **SNMP-Tabellenzeile ist fehlerhaft** pro solcher Tabelle hinzu, mit Row `*`: einen Vorfall pro Zeile für Tunnel, Routing-Nachbarn und die Access Points eines Controllers („IPsec Tunnels: row unhealthy“, oder „Access Points: row unhealthy“ für einen Access Point, der von seinem Controller verschwunden ist), und eine Warnung pro Zeile für Hardwaretabellen und Funkmodule.

SNMP walk failing ist bewusst eine Warnung statt eines Vorfalls: Das Gerät ist nicht ausgefallen, jemanden um 2 Uhr nachts deswegen zu wecken, wäre also falsch, aber sein Inventar wird nicht mehr aktualisiert, und jemand sollte die Anmeldedaten in Ordnung bringen. Bei einem nur angepingten Gerät löst es nie aus, weil das Kriterium nicht ausgewertet wird, wenn kein Walk lief, und auch nicht bei einem Gerät, das auf nichts antwortet, denn das ist ein Fall für **Device unreachable**: Es prüft auch **Gerät ist erreichbar (ICMP)**.

Es setzt außerdem den Status des Monitors auf online, wenn es zutrifft. Seine Warnung löst sich bei der ersten Abfrage auf, deren Walk gelingt.

Die anderen Warnungen des Pakets ändern keinen Status, und ein Kriterium, das keinen Status ändert, entscheidet keinen: Der Status kommt von den Kriterien, die ihn ändern, Device unreachable, Interface down und den Vorfällen der Tabellen, und wenn keines von ihnen zutrifft, steht der Monitor auf seinem Standardstatus, online. Ein Gerät, das eine Abfrage verpasste und mit einem Port über 80 %, einem Port mit Fehlern, einer Optik jenseits ihres Schwellenwerts oder einem ausgefallenen Lüfter zurückkam, ist bei dieser Abfrage also online, mit offener Warnung. Früher blieb es offline, solange eine dieser Warnungen weiter zutraf, mit behobenem Vorfall und roter Statusseite: Nur das erste zutreffende Kriterium entschied über den Status. Monitore, die zuvor aus dem Paket erstellt wurden, brauchen dafür keine Änderung. Damit **SNMP walk failing** bei einem Gerät, das auf nichts antwortet, still bleibt, fügen Sie diesem Kriterium in einer Vorlage oder einem Monitor, die zuvor aus dem Paket erstellt wurden, die Bedingung **Gerät ist erreichbar (ICMP)** gleich Wahr hinzu; verwenden Sie dann **Aus Vorlage synchronisieren** für die Monitore der Vorlage. Die Monitore einer Warnungsrichtlinie folgen ihrer Vorlage von selbst.

Jedes Kriterium des Pakets prüft etwas Eigenes, daher eröffnet jedes seine eigene Warnung oder seinen eigenen Vorfall, egal was bei derselben Abfrage sonst zutrifft: Ein Port über 80 % und ein Port mit Fehlern bei einer Abfrage sind **Interface saturated** und **Interface errors**, zwei Warnungen, die sich jeweils auflösen, wenn ihr eigenes Problem behoben ist. Ein Kriterium, das Sie hinzufügen und das dasselbe prüft wie eines des Pakets, nur mit einem anderen Schwellenwert, etwa eine kritische Stufe über 95 % für **Interface saturated**, ist eine Stufe davon: Das Gerät oder der Port erhält eine einzige Warnung, von dem der beiden, das in der Liste zuerst steht.

Die drei Transceiver-Kriterien lösen eine Warnung pro Port aus (`*`) und sind aus demselben Grund Warnungen statt Vorfälle: Eine dunkle Optik nimmt ihre Schnittstelle bereits außer Betrieb, und Interface down alarmiert dafür, während diese sagen, warum, oder warnen, bevor es passiert. 2 dB sind etwa ein Drittel des Lichts: deutlich mehr als die wenigen Zehntel dB, um die eine gesunde Verbindung von Tag zu Tag schwankt, und früh genug, um einen Stecker zu reinigen, bevor die Verbindung ihre Reserve verliert. Keines von ihnen kann bei einem Gerät auslösen, das keine Optiken meldet.

Legen Sie nach dem Hinzufügen des Pakets wie üblich für jedes Kriterium Schweregrade und Bereitschaftsrichtlinien fest; die Schwellenwerte sind wie bei jedem selbst gebauten Kriterium bearbeitbar.

## SNMP-Traps

Die Abfrage erkennt ein Problem bei der nächsten Abfrage; Traps erkennen es in Sekunden. Jede Sonde betreibt einen SNMP-Trap-Empfänger, der v1-, v2c- und v3-Traps und Informs annimmt und an OneUptime weiterleitet. Er bestätigt jeden Inform, den er annimmt, damit das Gerät ihn nicht erneut sendet.

```mermaid title="Vom Trap zum Vorfall"
flowchart TB
    Device["Netzwerkgerät"]
    Probe["Trap-Empfänger der<br/>Sonde, UDP 162"]
    Match["OneUptime ordnet die<br/>Quell-IP einem Gerät zu"]
    Monitors["Die Netzwerkgerät-<br/>Monitore des Geräts"]
    Incident["Vorfall oder Warnung"]
    Device -->|"Trap"| Probe
    Probe -->|"Weitergeleitet"| Match
    Match --> Monitors
    Monitors -->|"Kriterium erfüllt"| Incident
```

### Den Trap-Empfänger einschalten

Der Empfänger ist standardmäßig an und lauscht auf UDP 162. Konfigurieren Sie ihn auf der Sonde mit Umgebungsvariablen:

| Umgebungsvariable | Beschreibung | Standard |
| --- | --- | --- |
| `PROBE_SNMP_TRAP_RECEIVER_ENABLED` | Auf `false` setzen, um den Trap-Empfänger abzuschalten. | `true` |
| `PROBE_SNMP_TRAP_RECEIVER_PORT` | Der UDP-Port, auf dem der Empfänger lauscht. | `162` |
| `PROBE_SNMP_TRAP_RATE_LIMIT_PER_MINUTE` | Wie viele Traps er pro Minute weiterleitet, bevor er den Rest verwirft. | `300` |
| `PROBE_SNMP_ENGINE_ID` | Die SNMPv3-Engine-ID der Sonde, in Hex (5 bis 32 Oktette). Setzen Sie sie nur, um die Engine-ID eines Empfängers zu behalten, den diese Sonde ersetzt. | Aus der ID der Sonde abgeleitet |

Das Limit gilt für alle Geräte zusammen. Ist es aufgebraucht, kommen die Traps eines Geräts, das weniger als ein Zehntel davon gesendet hat, weiterhin durch, für alle diese Geräte zusammen noch einmal so viele. So bringt ein einzelnes lautes Gerät die anderen nicht zum Schweigen. Den Rest verwirft die Sonde und schreibt ins Log, wie viele es waren und welche Adresse am meisten gesendet hat. Einen Inform, den sie verwirft, bestätigt sie nicht, sodass das Gerät ihn erneut sendet.

Mit Host-Networking, das jede Einrichtung auf der Seite [Benutzerdefinierte Sonden](/docs/probe/custom-probe) verwendet, empfängt die Sonde Traps unter der eigenen Adresse des Hosts. Ohne Host-Networking veröffentlichen Sie den UDP-Port, damit Traps die Sonde erreichen:

```bash
docker run ... -p 162:162/udp oneuptime/probe
```

Außerhalb von Docker braucht ein Port unter 1024 erhöhte Rechte: Führen Sie die Sonde mit ihnen aus, oder setzen Sie `PROBE_SNMP_TRAP_RECEIVER_PORT` auf einen Port über 1024 und senden Sie die Traps Ihrer Geräte dorthin. Ein fehlgeschlagenes Binden wird protokolliert und beeinträchtigt die Abfrage nie. Die Seite der Sonde nennt einen Port, den sie nicht öffnen kann, und die Sonde versucht es alle 30 Sekunden erneut.

`probe-1`, die Sonde, die ein selbst gehostetes OneUptime mit Docker Compose betreibt, nutzt das eigene Netzwerk des Servers und nimmt Traps an dessen Port 162 an. Belegt ein anderes Programm auf dem Server diesen Port, setzen Sie `GLOBAL_PROBE_1_SNMP_TRAP_RECEIVER_PORT=1162` in `config.env`, führen Sie `npm start` aus, und senden Sie die Traps Ihrer Geräte an Port 1162. `GLOBAL_PROBE_1_SNMP_TRAP_RECEIVER_ENABLED=false` schaltet ihren Trap-Empfänger aus.

Richten Sie dann das Trap-Ziel Ihrer Geräte auf die Sonde, auf Cisco IOS zum Beispiel:

```text
snmp-server host <probe-ip> traps version 2c <community>
```

### SNMPv3-Traps und -Informs

Ein SNMPv3-Trap ist mit den Schlüsseln eines Benutzers signiert und meist auch verschlüsselt, daher nimmt eine Sonde ihn nur von einem Benutzer an, den sie kennt: den SNMPv3-Anmeldedaten der ihr zugewiesenen Geräte und dem Standard-Anmeldedatenprofil jedes Standorts, dessen **Standardsonde** sie ist. Die eigenen SNMP-Anmeldedaten jedes Geräts, sein Anmeldedatenprofil und das Standardprofil seines Standorts zählen alle, ein über v2c abgefragtes Gerät kann seine Traps also trotzdem als SNMPv3-Benutzer des Standorts senden, und ein noch nicht hinzugefügtes Gerät kann sie als SNMPv3-Benutzer seines Standorts senden. Auf der Sonde wird nichts eingerichtet:

1. Geben Sie dem Gerät, seinem Anmeldedatenprofil oder seinem Standort den SNMPv3-Benutzer, als der das Gerät seine Traps sendet: Benutzername, Sicherheitsstufe sowie Authentifizierungs- und Privacy-Protokoll mit ihren Passphrasen (siehe [SNMP-Anmeldedaten und Anmeldedatenprofile](#snmp-anmeldedaten-und-anmeldedatenprofile)).
2. Richten Sie die SNMPv3-Traps des Geräts auf die Sonde. Auf Cisco IOS zum Beispiel:

   ```text
   snmp-server group TRAPS v3 priv
   snmp-server user san-monitor TRAPS v3 auth sha <auth-passphrase> priv aes 128 <priv-passphrase>
   snmp-server host <probe-ip> traps version 3 priv san-monitor
   ```

OneUptime übergibt jeder Sonde alle dreißig Sekunden ihre SNMPv3-Benutzer. Geänderte Anmeldedaten, ein geändertes Profil oder ein Gerät, das zu einer anderen Sonde wechselt, gelten daher innerhalb einer Minute, während der Empfänger weiter lauscht. Die Anmeldedaten bleiben im Ruhezustand verschlüsselt wie bei der Abfrage, und die Sonde hält sie nur im Arbeitsspeicher und protokolliert sie nie.

Jeder Benutzer wird mit den Adressen der Geräte übergeben, die ihn tragen, und die Sonde probiert zuerst die Benutzer der Geräte mit der Quelladresse eines Traps, dann die übrigen, höchstens 64 Benutzer desselben Namens pro Trap. Ein über seinen DNS-Namen hinzugefügtes Gerät bringt die Adresse mit, in die sein Name aufgelöst wird und die alle fünf Minuten neu nachgeschlagen wird, sodass sein Benutzer zuerst probiert wird, wie viele Geräte sich seinen Benutzernamen auch teilen, wie bei einem flottenweiten Benutzer mit einer Passphrase pro Standort.

**Welche Schlüssel welche Sonde erreichen.** Eine Sonde erhält genau diese SNMPv3-Benutzer und keine anderen:

| Anmeldedaten | Übergeben an |
| --- | --- |
| Die eigenen SNMPv3-Anmeldedaten eines Geräts | Die Sonde, der das Gerät zugewiesen ist. |
| Das Anmeldedatenprofil, das ein Gerät angibt | Die Sonde, der das Gerät zugewiesen ist. |
| Das Standard-Anmeldedatenprofil eines Standorts | Die Sonde jedes Geräts am Standort und die eigene **Standardsonde** des Standorts, schon bevor ein Gerät am Standort hinzugefügt ist. |

Die übrigen Anmeldedatenprofile eines Projekts, das Standardprofil eines anderen Standorts und das Standardprofil eines Standorts, der seine Sonde nur von einem übergeordneten Standort erbt, erreichen keine Sonde. Die Benutzer eines Projekts erreichen nie die Sonde eines anderen Projekts. Eine globale Sonde erhält die Benutzer jedes Projekts, das sie nutzt, jeden zusammen mit den Projekten, die ihn haben, und ein damit signierter Trap wird nur in einem Projekt gespeichert, dessen eigene Anmeldedaten ihn signiert haben: Die Geräte eines Projekts bekommen nie die Traps eines anderen Projekts, egal von welcher Adresse sie senden.

Der Empfänger nimmt die Protokolle an, die die Abfrage verwendet: MD5-, SHA-1-, SHA-256- und SHA-512-Authentifizierung sowie DES-, AES-128- und AES-256-Verschlüsselung. Ein Trap muss mit mindestens der Sicherheit kommen, für die sein Benutzer eingerichtet ist: Traps eines authPriv-Benutzers werden abgelehnt, wenn sie unauthentifiziert oder unverschlüsselt ankommen.

**Traps, Informs und die Engine-ID der Sonde.** Ein Trap wird mit der eigenen SNMP-Engine-ID des Geräts authentifiziert, es gibt also nichts einzurichten. Ein Inform wird mit der Engine-ID der Sonde authentifiziert, die die meisten Geräte selbst ermitteln. Manche brauchen sie eingetippt: Geben Sie auf Cisco IOS `snmp-server engineID remote <probe-ip> <engine-id>` ein, bevor Sie den Benutzer anlegen. Öffnen Sie **Monitore → Einstellungen → Sonden** und wählen Sie die Sonde: Ihre Karte **SNMP-Traps** zeigt die Engine-ID zum Kopieren. Die einer globalen Sonde steht dort in der Spalte **SNMPv3-Engine-ID** der Liste **Globale Sonden** und auf der Seite **Protokolle** jedes Geräts dieser Sonde. Sie wird aus der ID der Sonde abgeleitet und bleibt daher über Neustarts, Upgrades und Replikate der Sonde hinweg gleich; setzen Sie `PROBE_SNMP_ENGINE_ID`, um eine andere zu wählen.

Informs werden bestätigt, bei v2c wie bei v3. Ein Inform, der erneut gesendet wird, weil seine Bestätigung verloren ging, wird erneut bestätigt und nur einmal erfasst.

**Das Zeitfenster.** Wie `snmptrapd` von Net-SNMP lehnt der Empfänger einen Trap ab, dessen Engine-Boots und -Zeit um mehr als 150 Sekunden hinter den letzten Trap des Geräts zurückgehen: eine wiederholte oder verspätete Kopie oder ein Gerät, das neu gestartet ist, ohne den Neustart in seinen Engine-Boots zu zählen. Ein Inform muss innerhalb von 150 Sekunden der eigenen Zeit der Sonde liegen.

**Abgelehnte SNMPv3-Traps** werden nie weitergeleitet, und nichts von ihrem Inhalt wird gespeichert oder protokolliert: nur woher sie kamen, als welcher Benutzer sie gesendet wurden und warum. Die Karte **SNMP-Traps** der Sonde listet die des letzten Tages auf, etwa „12 SNMPv3-Traps von 10.20.0.5 sind fehlgeschlagen: unbekannter Benutzer „san-monitor““, jeweils mit den Geräten, von denen sie kamen, mit Links zu deren Seiten, und mit dem, was zu ändern ist. Die Karte nennt nur die Geräte, die Sie lesen dürfen, sodass jemand, der die Sonde lesen darf, ihre Geräte aber nicht, jede Ablehnung unter ihrer Adresse sieht. Die Seiten **Übersicht** und **Protokolle** eines Geräts sagen dasselbe über die Traps, die von dem Gerät kamen: von seinem Hostnamen, von einer seiner **Weitere Adressen** oder von der Adresse, in die sein DNS-Name aufgelöst wird und die OneUptime nachschlägt, wenn es Traps den Geräten zuordnet. Dort zeigt ein an eine andere Engine-ID gesendeter Inform die Engine-ID der Sonde gleich mit, zum Kopieren. Ein von dieser Adresse als dieser Benutzer angenommener Trap hebt es auf.

Eine Sonde, die mehrere Replikate betreibt, hat in jedem einen Trap-Empfänger, und jedes sieht nur die Traps, die es erreichen. Die Karte zeigt sie alle zusammen: die Ablehnungen jedes Replikats, über alle hinweg gezählt, wann eines von ihnen zuletzt einen Trap angenommen hat und warum eines nicht lauschen kann, falls eines es nicht kann. Ein Replikat, das nicht mehr meldet, etwa ein ersetzter Pod, fällt innerhalb von zwei Minuten heraus.

Eine globale Sonde dient vielen Projekten, daher hat sie keine solche Karte. Was sie ablehnt, wird beim Eintreffen nach Projekt aufgeteilt, und jedes Projekt sieht nur die Ablehnungen von den Adressen seiner eigenen Geräte, eingegeben oder aus ihren DNS-Namen aufgelöst, auf den Seiten dieser Geräte. Eine Ablehnung von einer Adresse, die kein Gerät der Sonde hat oder die Geräte mehrerer Projekte haben, wie auch immer jedes sie hat, wird keinem Projekt angezeigt: Ein DNS-Name, der in eine Adresse aufgelöst wird, die ein Gerät eines anderen Projekts hat, zeigt die Ablehnung keinem der beiden. Ein Trap, der als ein Benutzername gesendet wurde, den Ihr Projekt nicht hat, erscheint als unbekannter Benutzer, was auch immer die Sonde sonst festgestellt hat, denn genau das würde Ihr Projekt ändern.

| Grund | Was zu ändern ist |
| --- | --- |
| Unbekannter Benutzer | Kein Gerät der Sonde hat einen SNMPv3-Benutzer dieses Namens. Fügen Sie ihn den Anmeldedaten des Geräts, seinem Anmeldedatenprofil oder dem Standardprofil seines Standorts hinzu, oder korrigieren Sie den Namen auf dem Gerät. |
| Falsche Authentifizierungs-Passphrase oder falsches Protokoll | Gleichen Sie Authentifizierungs-Passphrase und -Protokoll des Geräts an die an, die OneUptime für diesen Benutzer hat. |
| Falsche Passphrase oder falsches Protokoll für die Verschlüsselung | Gleichen Sie Passphrase und Protokoll des Geräts für die Verschlüsselung an die an, die OneUptime für diesen Benutzer hat. |
| Außerhalb des Zeitfensters | Die Engine-Uhr des Geräts ist zurückgegangen. Seine Traps werden wieder angenommen, sobald es einen Neustart in seinen Engine-Boots zählt. |
| An eine andere Engine-ID gesendet | Ein Inform wurde an eine andere Engine-ID als die der Sonde gesendet. Geben Sie dem Gerät die Engine-ID der Sonde. |
| Weniger Sicherheit, als für den Benutzer eingerichtet ist | Stellen Sie die Trap-Sicherheitsstufe des Geräts auf die ein, die OneUptime für den Benutzer hat. |

Im Trap-Verlauf sagt ein SNMPv3-Trap neben seiner OID und seinen Varbinds, was angekommen ist: Version 3, den Benutzer, als der er authentifiziert wurde, ob er auch verschlüsselt war, und die Engine-ID des Geräts, das ihn gesendet hat.

### Wie Traps Monitoren zugeordnet werden

Traps werden über das Geräteinventar zugeordnet:

1. Ein Trap trifft beim Empfänger einer Sonde ein, der bis zu einer Sekunde auf weitere wartet und sie gemeinsam an OneUptime weiterleitet, in der Reihenfolge, in der er sie empfangen hat.
2. OneUptime sucht die dieser Sonde zugewiesenen Netzwerkgeräte, deren Hostname, oder eine ihrer **Weitere Adressen**, die Quell-IP-Adresse des Traps ist, oder deren DNS-Name in sie aufgelöst wird.
3. Der Trap wird im Trap-Verlauf des Geräts protokolliert, und jeder Netzwerkgerät-Monitor auf einem passenden Gerät wertet ihn gegen seine Kriterien aus, typischerweise einen Filter **SNMP-Trap empfangen (Trap-OID)**. Auf einem selbst gehosteten Server mit ausgeschalteter Telemetrie-Erfassung (`DISABLE_TELEMETRY_INGESTION=true`) werden Traps nicht protokolliert, aber die Monitore werten sie weiterhin aus und lösen Vorfälle und Warnungen aus. Das Protokoll eines Traps durchläuft wie jedes andere die [Drop-Filter und Scrub-Regeln](/docs/telemetry/drop-filters-and-scrub-rules) des Projekts und seine [Protokoll-Pipelines](/docs/telemetry/log-pipelines); die Monitore werten den Trap selbst aus, auch wenn sein Protokoll verworfen wird.

Die Zuordnung erfolgt über die Adresse, nicht über Anmeldedaten, ein nur angepingtes Gerät kann also trotzdem v1- und v2c-Traps empfangen: Ein Gerät, für das Sie keine Leseberechtigungen haben, kann sie trotzdem senden. Ein SNMPv3-Trap braucht außerdem den Benutzer, mit dem er signiert ist (siehe [SNMPv3-Traps und -Informs](#snmpv3-traps-und-informs)), und wird dann ebenfalls über seine Adresse zugeordnet, und darüber, wer ihn signiert hat, wenn sich Geräte die Adresse teilen. Registrieren Sie das Gerät mit der Adresse, von der es Traps sendet, oder fügen Sie diese Adresse auf seiner **Einstellungen**-Seite zu seinen **Weitere Adressen** hinzu. Generische SNMPv1-Traps (coldStart, linkDown, linkUp und so weiter) werden in ihre Standard-SNMPv2-Benachrichtigungs-OIDs umgewandelt, linkDown passt also unabhängig von der SNMP-Version auf die Trap-OID `1.3.6.1.6.3.1.1.5.3`.

Ein über seinen DNS-Namen hinzugefügtes Gerät wird über die Adresse zugeordnet, unter der seine Sonde es zuletzt abgefragt hat, und über die Adresse, in die sein Name aufgelöst wird und die OneUptime mit dem eigenen Resolver des Servers nachschlägt, wenn kein Gerät die Adresse des Traps als Hostnamen oder unter seinen **Weitere Adressen** hat. Es schlägt die Namen einer Sonde jeweils zwei auf einmal nach, sodass der Rest des Servers nie auf sie wartet. Jede Antwort wird fünf Minuten lang behalten und dann im Hintergrund neu nachgeschlagen, solange sie noch gilt, und solange DNS nicht antwortet, gilt die letzte Antwort bis zu einen Tag lang weiter. Ein Name, der keine Antwort erhält, wird nach dreißig Sekunden erneut angefragt. Ein Trap, der von einem Gerät stammen kann, dessen Name noch unbeantwortet ist, wartet bis zu zehn Minuten auf die Antwort, und die Traps nach ihm von derselben Adresse warten hinter ihm, sodass sie der Reihe nach ausgewertet werden. Syslog-Nachrichten und Flow-Datensätze, die die Sonde weiterleitet, werden auf dieselbe Weise zugeordnet, warten aber höchstens fünf Sekunden; bis dahin unbeantwortete Namen werden für die nachfolgenden weiter aufgelöst.

**Geräte, die von einer Adresse senden.** Manche Geräte senden ihre Traps von einer Adresse, die sie sich teilen: Blades von der Management-Adresse ihres Chassis, Cluster-Mitglieder von einer virtuellen Adresse, Geräte hinter einem NAT. Ein v1- oder v2c-Trap trägt nichts außer dieser Adresse und geht an jedes Gerät, das sie hat, sodass ein Monitor für jedes davon einen Vorfall eröffnen kann. Ein SNMPv3-Trap ist signiert und geht an das Gerät, von dem er kam. Von den Geräten mit seiner Adresse geht er nur an die eines Projekts, dessen Anmeldedaten ihn signiert haben, dann an das, dessen Abfragen die Engine-ID lesen, von der er gesendet wurde, dann an das, das die Anmeldedaten trägt, die ihn signiert haben. Die **Übersicht** eines Geräts zeigt seine eigene **SNMPv3-Engine-ID**, sobald eine Abfrage sie liest, mit welcher SNMP-Version das Gerät auch abgefragt wird: Eine SNMPv3-Abfrage erfährt sie vom Agenten des Geräts, und eine v1- oder v2c-Abfrage fragt den Agenten über die Community des Geräts nach seiner `snmpEngineID` oder, wenn die SNMP-Ansicht der Community sie auslässt, per SNMPv3-Engine-Discovery an der Adresse des Geräts, die keine Anmeldedaten braucht. Nur die eigene Abfrage eines Geräts setzt sie, nie ein Trap. Geben Sie daher jedem Gerät einen eigenen SNMPv3-Benutzer oder lassen Sie seine Abfragen seine Engine-ID lesen: Geräte, die sich den Standardbenutzer eines Standorts teilen, werden unterschieden, sobald alle bis auf eines abgefragt wurden. Ein Trap, den nichts unterscheidet, geht an jedes Gerät mit der Adresse, wie ein v2c-Trap.

**Ein noch nicht hinzugefügtes Gerät.** Ein Trap von einer Adresse, die keinem Gerät gehört, wird als Trap aus unbekannter Quelle gespeichert, und die Seite **Ereignisse** des Netzwerks führt die Adresse unter **Sendet Syslog oder SNMP-Traps, noch kein Gerät**, ob der Trap ein Ereignis ist oder ein eigener Trap eines Herstellers, der nur unter Protokolle zu finden ist. Dort oder bei seinem Ereignis öffnet **Als Gerät hinzufügen** das Formular mit bereits ausgefüllter Adresse und Sonde. Auf der eigenen Sonde eines Projekts wird jeder solche Trap gespeichert. Auf einer globalen Sonde wird nur ein SNMPv3-Trap gespeichert, der mit den Anmeldedaten eines Projekts signiert ist, und zwar in diesem Projekt, solange es ein Gerät auf der Sonde hat oder einen Standort, dessen Standardsonde sie ist: Ein v1-, v2c- oder nicht authentifizierter Trap könnte von jedem stammen und wird nirgends gespeichert. Ein mit dem Standard-Anmeldedatenprofil eines Standorts signierter Trap füllt auch diesen Standort aus, sodass das neue Gerät von der Standardsonde des Standorts mit diesem Profil abgefragt wird, wie seine Nachbarn.

#### Beispiel: einen Vorfall bei linkDown auslösen

- **Filtertyp**: SNMP Trap Received (Trap OID)
- **Filterbedingung**: Gleich
- **Wert**: `1.3.6.1.6.3.1.1.5.3`

Der Filter bietet auch Enthält, Beginnt mit und Endet mit an, ein Kriterium kann also eine Familie von Enterprise-Traps über ein OID-Präfix erfassen.

#### Beispiel: Ereignisse unterscheiden, die eine Trap-OID teilen

Manche Hersteller senden jedes Ereignis als denselben Trap und legen das Ereignis in einen Text-Varbind: Jede Benachrichtigung einer Sophos Firewall ist `sfosNotification` (`1.3.6.1.4.1.2604.5.1.8.1.1`) mit der Nachricht in `sfosTrapMessage` (`1.3.6.1.4.1.2604.5.1.8.1.2`). Kombinieren Sie beides in einem Kriterium:

- **SNMP-Trap empfangen (Trap-OID)**: Gleich `1.3.6.1.4.1.2604.5.1.8.1.1`
- **SNMP-Trap-Varbind-Wert**: Varbind-OID `1.3.6.1.4.1.2604.5.1.8.1.2`, Enthält `IPSec`

Ein negativer Filter (Enthält nicht, Ungleich, Ist leer) ist nur erfüllt, wenn kein Varbind im Geltungsbereich auf seine positive Form passt. Lassen Sie die Varbind-OID leer, um jeden Varbind zu durchsuchen, den der Trap trägt.

## Vorlagenvariablen für Warnungen

Vorlagen für Vorfälle und Warnungen eines Netzwerkgerät-Monitors können diese Variablen verwenden:

| Variable | Beschreibung |
| --- | --- |
| `{{isOnline}}` | Ob das Gerät per Ping oder SNMP erreichbar ist (true oder false) |
| `{{responseTimeInMs}}` | Die Dauer des SNMP-Walks in Millisekunden |
| `{{failureCause}}` | Die Fehlermeldung, wenn der SNMP-Walk fehlgeschlagen ist |
| `{{isTimeout}}` | Ob beim SNMP-Walk das Zeitlimit überschritten wurde (true oder false) |
| `{{oidResponses}}` | Die OID-Antworten, als Array |
| `{{OID_NAME}}` | Der Wert einer OID, nach ihrem Namen: `{{sysUpTime}}` |
| `{{sysName}}` | Der Gerätename aus der SNMP-Systemgruppe |
| `{{sysDescr}}` | Die Gerätebeschreibung aus der SNMP-Systemgruppe |
| `{{sysObjectId}}` | Die Enterprise-OID des Herstellers (der Fingerabdruck des Geräts) |
| `{{sysLocation}}` | Der Gerätestandort aus der SNMP-Systemgruppe |
| `{{downInterfaces}}` | Die Schnittstellen, die administrativ aktiv, aber betrieblich ausgefallen sind, jede mit `name`, `alias` und `interfaceIndex` |
| `{{interfacesTotal}}` | Wie viele Schnittstellen abgefragt wurden |
| `{{interfacesUp}}` | Schnittstellen, die administrativ und betrieblich aktiv sind |
| `{{interfacesDown}}` | Schnittstellen, die administrativ aktiv, aber betrieblich ausgefallen sind |
| `{{interfaceWalkFailure}}` | Die Fehlermeldung, wenn der Schnittstellen-Walk fehlgeschlagen ist |
| `{{trapOid}}` | Die Trap-OID, bei Prüfungen, die ein Trap ausgelöst hat |
| `{{trapSourceIp}}` | Die Adresse, von der der Trap kam, bei Prüfungen, die ein Trap ausgelöst hat |
| `{{trapVarbinds}}` | Die Varbinds, die der Trap trug, jeder mit `oid` und `value` |
| `{{trapInterface}}` | Die Schnittstelle, um die es in einem Trap geht: der Name, den er mitbringt, oder der, den der Walk des Geräts für ihren Index erfasst hat |
| `{{trapAlarmCounter}}` / `{{trapAlarmDirection}}` | Bei einem RMON-Alarm (einem MDS-Port-Monitor-Alarm) der Zähler, der seinen Schwellenwert überschritten hat, und `rising` oder `falling` |
| `{{trapAlarmValue}}` / `{{trapAlarmThreshold}}` | Bei einem RMON-Alarm der Wert des Zählers und der überschrittene Schwellenwert |
| `{{tables.<key>.rowCount}}` | Die in einer [SNMP-Tabelle](#snmp-tabellen) abgefragten Zeilen, nach ihrem Schlüssel: `{{tables.ipsec_tunnels.rowCount}}` |
| `{{tables.<key>.unhealthyRowCount}}` / `{{tables.<key>.unhealthyRows}}` | Die Zeilen mit einem Status außerhalb ihrer gesunden Werte, jede mit `name`, `index` und `values.<column>` |
| `{{tables.<key>.rows}}` | Jede Zeile (bis zu 50), jede mit `name`, `index` und `values.<column>`, mit Spaltennamen in Kleinbuchstaben und Leerzeichen als `_` |
| `{{snmpTable}}` / `{{snmpTableRow}}` | Bei einer Warnung pro Zeile (Row `*`) die Tabelle und die Zeile, um die es geht |

`{{isOnline}}` wird bei jeder Abfrage gefüllt. Jede andere Variable kommt aus dem SNMP-Walk, bei einer reinen Ping-Abfrage sind sie also alle leer: Schreiben Sie Vorlagen, die mit `{{isOnline}}` und dem Namen des Geräts beginnen, wenn der Geltungsbereich einer Richtlinie Geräte ohne Anmeldedaten einschließen könnte. Die Schnittstellen- und Systemvariablen brauchen außerdem eingeschaltetes Schnittstellen-Walking, und die Trap-Variablen werden nur gesetzt, wenn ein Trap die Prüfung ausgelöst hat. Ein Vorfalltitel wie dieser:

```text
{{downInterfaces.0.name}} on {{sysName}} is down
```

lautet dann „Gi0/1 on core-switch-01 is down“. [Vorlagen für Vorfälle und Warnungen](/docs/monitor/incident-alert-templating) erklärt die Vorlagen allgemein.

## Netzwerktopologie

**Netzwerk → Topologie → Gerätetopologie** ist eine Live-Karte Ihres Netzwerks, gebaut aus den LLDP-Nachbarn, die Schnittstellen-Walks sammeln, ergänzt um CDP in Cisco-Umgebungen. Verwaltete Geräte sind gefüllt und nicht verwaltete LLDP-Partner hohl; die Farbe eines Knotens ist der Status seines Geräts, und ein Klick auf ein verwaltetes Gerät öffnet es.

Damit sich die Karte füllt:

- Geben Sie den Geräten SNMP-Anmeldedaten. Nachbartabellen kommen aus dem Walk, ein nur angepingtes Gerät erscheint also auf der Karte, meldet aber keine eigenen Nachbarn.
- Lassen Sie **Schnittstellen abfragen** in den Abfrageeinstellungen der Geräte an: Die Nachbartabellen werden mit den Schnittstellen abgefragt.
- Schalten Sie LLDP, oder CDP auf Cisco-Geräten, auf den Geräten selbst ein.
- Verbinden Sie in einem Meraki-Netzwerk das Dashboard. Eine [Meraki-Verbindung](/docs/monitor/network-traffic#cisco-meraki-ohne-netflow) zeichnet die Kabel, die Meraki kennt, auch die einer MX, die nur auf Ping antwortet.

Klicken Sie auf einen nicht verwalteten Partner, und **Zur Überwachung hinzufügen** registriert ihn als sondenabgefragtes Gerät. Es übernimmt die Sonde, auf die sich seine Nachbarn einigen, wird also ab seiner ersten Abfrage angepingt, und Sie können später Anmeldedaten hinzufügen, wenn sich herausstellt, dass es SNMP hat.

### Formen und Symbole für Geräterollen

Jede Geräterolle hat eine Form und kann ein Symbol darin haben, beides festgelegt unter **Netzwerk → Einstellungen → Geräterollen**. Die Form sagt, wo ein Gerät im Netzwerk sitzt, und das Symbol, was es ist. So lassen sich Rollen mit derselben Form, etwa ein Drucker, ein Kiosk und eine Kasse, auf einen Blick unterscheiden.

Wählen Sie eines der 29 Symbole, die OneUptime zeichnet: **Auf der Karte** zeigt die Rolle, wie die Karte sie zeichnen wird, und **Symbol entfernen** lässt der Rolle nur ihre Form. Eine neue Rolle beginnt mit dem Symbol, das ihr Name nahelegt, also beginnt „Lobby Kiosk“ mit dem Kiosk. Die integrierten Rollen bringen Symbole mit, und Rollen, die es schon vor den Symbolen gab, haben das Symbol erhalten, das ihr Name nahelegt, sofern er eines nahelegt.

Die Karte zeichnet das Symbol, sobald Sie weit genug hineinzoomen, um Namen zu lesen, anstelle der Schnittstellenzahlen, die im Tooltip und in der Seitenleiste bleiben. Das Symbol steht auch in der Legende, im PDF-Export, in der Geräteliste und auf den Seiten jedes Geräts. Symbole werden von OneUptime gezeichnet, nicht hochgeladen, daher nehmen sie die Statusfarbe des Geräts an, bleiben bei jedem Zoom scharf und werden so gedruckt, wie sie angezeigt werden.

Über die API nimmt `topologyIcon` einer Rolle einen dieser Schlüssel an: `router`, `switch`, `firewall`, `wireless-access-point`, `load-balancer`, `modem`, `cellular`, `internet`, `cloud`, `server`, `virtual-machine`, `storage`, `desktop`, `laptop`, `mobile-phone`, `tablet`, `ip-phone`, `printer`, `camera`, `display`, `speaker`, `barcode-scanner`, `pos-terminal`, `kiosk`, `ups`, `power`, `sensor`, `iot-device` und `door-access`. Groß- und Kleinschreibung spielt keine Rolle, ein leerer Wert entfernt das Symbol, und jeder andere Wert wird abgelehnt.

### Erkannte Geräte

**Netzwerk → Topologie → Erkannte Geräte** listet jedes Gerät, das Ihre Switches, Router und Netzwerk-Controller gesehen haben, ob überwacht oder nicht. Die Liste öffnet mit **Nicht überwacht**, den Geräten, über die noch zu entscheiden ist; **Überwacht**, **Auf der Karte ausgeblendet** und **Alle** zeigen die übrigen. Die Schaltfläche **Erkannte Geräte** der Karte öffnet sie und sagt, wie viele Geräte nicht überwacht werden; auf der Karte eines Standorts öffnet sie die Liste dieses Standorts. Der **Name** eines Geräts ist die Klassifizierung, die Sie ihm mit **Klassifizierung bearbeiten** gegeben haben, sonst sein Hostname, seine IP-Adresse oder seine MAC-Adresse, nie sein Hersteller. Daneben stehen **IP-Adresse**, **MAC-Adresse**, **Anbieter**, **Gesehen an** (der Switch, sein Port und das VLAN), **Zuletzt gesehen** und **Status**: **Überwacht**, mit einem Link zum Gerät, **Nur erkannt**, **Auf der Karte ausgeblendet** oder **Länger nicht gesehen**. Die Suche findet ein Gerät über seinen Namen, seine IP-Adresse, seinen Anbieter oder seine MAC-Adresse, mit oder ohne Trennzeichen. **Zuletzt gesehen** sagt, wann ein Gerät zuletzt da war.

Wählen Sie Geräte aus, oder jedes Gerät, das zur Suche passt, und dann:

- **Zur Überwachung hinzufügen** importiert sie so, wie die Hosts eines Scans importiert werden (siehe [Importieren, was ein Scan gefunden hat](#importieren-was-ein-scan-gefunden-hat)), mit denselben Wahlmöglichkeiten: wie oft sie geprüft werden und ob jedes einen Monitor aus einer Monitorvorlage bekommt. Eine **Geräterolle** sagt, was sie sind, und ein **SNMP-Anmeldedatenprofil** fragt sie ab; ohne Profil wird ein Gerät angepingt und mit dem Standardprofil seines Standorts abgefragt, wenn der Standort eines hat. Jedes Gerät kommt an den Standort, an dem es gesehen wurde, behält die MAC-Adresse, mit der es gesehen wurde, und wird von der Sonde des Switches abgefragt, der es gesehen hat. Ein Gerät, das bereits hinzugefügt ist, aber noch keinen Monitor hat, bekommt einen aus der gewählten Vorlage, und sonst ändert sich nichts an ihm: Das Fenster nennt die neuen Geräte und die, die einen Monitor bekommen, getrennt, und öffnet mit **Eine Überwachung pro Gerät**, wenn alle ausgewählten Geräte bereits hinzugefügt sind. Ein Gerät, das schon einen Monitor hat, bleibt außen vor, ebenso ein Gerät, das noch keine IP-Adresse hat, bis die ARP-Tabelle eines Routers oder ein Netzwerk-Controller eine meldet: Das Fenster nennt beide, mit dem Grund. Nichts wird doppelt hinzugefügt: Ein Gerät, dessen MAC-Adresse schon zu einem Gerät im Projekt gehört oder dessen IP-Adresse schon zu einem Gerät an seinem Standort gehört, zeigt **Bereits hinzugefügt**. Der Import läuft auf dem Server, Sie können das Fenster also schließen: Die Liste zeigt den Import, bis er fertig ist.
- **Auf der Karte ausblenden** nimmt sie nach Ihrer Bestätigung für alle im Projekt von der Topologiekarte. Nichts wird gelöscht, und ein überwachtes Gerät wird nie ausgeblendet: Die Karte zeigt es als das Gerät, das es ist, und seine Überwachung ändert sich nicht. **Auf Karte anzeigen** holt sie zurück, und **Anzeigen** neben der Zahl der ausgeblendeten Knoten der Karte zeigt alle im Projekt ausgeblendeten Knoten auf einmal wieder an.

Die eigenen Schaltflächen einer Zeile tun dasselbe für ein Gerät. Auf der Karte steht die IP-Adresse eines Knotens unter seinem Namen, und die Suche findet einen Knoten auch über seine IP-Adresse oder MAC-Adresse, wie auch immer ein Switch sie geschrieben hat. Klicken Sie auf der Karte auf ein erkanntes Gerät, und sein Bereich bietet **Zur Überwachung hinzufügen**, das es auf dieselbe Weise hinzufügt, sowie **Auf der Karte ausblenden**.

Ein Gerät, das 30 Tage lang nicht gesehen wurde, wird aus der Liste und von der Karte entfernt, sofern es nicht überwacht oder klassifiziert ist oder jemand es hinzugefügt oder geändert hat. Die Zeile unter der Liste sagt, wie lange Geräte bleiben; Projektinhaber und Projektadministratoren ändern das unter **Weitere Einstellungen → Nicht mehr gesehene Geräte → Entfernen nach**: 7, 14, 30, 60, 90, 180 oder 365 Tage oder **Nie**. Die Liste wird stündlich geprüft, und nichts, was ein Switch oder Controller gesehen hat, wird entfernt, solange er nichts meldet. Ein entferntes Gerät, das wieder gesehen wird, kommt als neues zurück und erscheint auf der Karte, auch wenn es vorher ausgeblendet war. Entfernte Geräte bleiben 30 Tage lang in der Datenbank und werden dann endgültig gelöscht, bei jeder Installation, auch bei selbst gehosteten.

### Das Layout wählen, mit dem die Karte öffnet

**Kartenoptionen → Karte anordnen** ordnet die Karte als **Automatisch**, **Nach Netzwerkschicht**, **Konzentrisch**, **Hub-and-Spoke** oder **Eltern und Kind** an. Die Karte öffnet mit dem Layout, das als **Standard** markiert ist: **Automatisch** für alle Geräte und **Nach Netzwerkschicht** für einen Standort, es sei denn, Ihr Projekt hat ein Layout für alle gewählt. Jeder kann beim Ansehen das Layout wechseln; beim nächsten Mal öffnet die Karte wieder mit dem Standard.

Projektinhaber und Projektadministratoren wählen den Standard: Wechseln Sie zu einem Layout und wählen Sie **Für alle als Standard festlegen**. Danach öffnet jede Ansicht der Gerätekarte damit: **Gerätetopologie**, ein Standort auf der **Karte** und der Tab **Netzwerk** von **Topologie**. Im Standardlayout setzt **Standard entfernen** jede Karte auf ihren eigenen Standard zurück. Verschobene Positionen werden für jedes Layout in Ihrem Browser gespeichert, sodass die Karte mit der Anordnung öffnet, die Sie in diesem Layout erstellt haben.

### Sich in einem großen Netzwerk zurechtfinden

Im Layout **Eltern und Kind** zeichnet ein Gerät mit sechs oder mehr Geräten, unter denen nichts weiter hängt, diese als kompaktes Raster unter sich statt als eine lange Reihe, verbunden durch rechtwinklige Linien, die kein Gerät und keinen Namen kreuzen. Das Layout wählt die Rasterform, mit der die ganze Karte am größten auf den Bildschirm passt.

Ein Gerät, unter dem etwas hängt, hat unter seinem Namen eine Schaltfläche `−`: Wählen Sie sie, um den Zweig auf das Gerät und die Zahl seiner Geräte einzuklappen, etwa `+24`, und wählen Sie die Zahl, um ihn wieder zu erweitern. **Alle Zweige einklappen** und **Alle Zweige erweitern** neben den Zoom-Schaltflächen klappen die Karte auf ihren Umriss zusammen und wieder auf. Ihr Browser merkt sich eingeklappte Zweige für jeden Standort.

Um einen Zweig für sich anzusehen, klicken Sie auf sein Gerät und wählen Sie **Nur diesen Zweig anzeigen**. Die Karte zeigt dann dieses Gerät und alles darunter, oben mit dem Pfad von der Spitze des Netzwerks: Wählen Sie einen Schritt, um die Ansicht auf den Zweig dieses Geräts zu erweitern, oder **Ganze Karte anzeigen**, um wieder alles zu sehen.

Die Suche bewegt die Karte zu den gefundenen Geräten. Die Pfeile neben der Zahl der Treffer oder die Eingabetaste im Suchfeld springen der Reihe nach zu jedem Treffer und markieren ihn mit einem Ring. Im Layout **Eltern und Kind** bleibt der Pfad von der Spitze des Netzwerks bis zu jedem Treffer hervorgehoben, und ein Treffer in einem eingeklappten Zweig wird mitgezählt, mit einer Schaltfläche, die die Zweige öffnet, in denen er liegt.

Sobald Sie Geräte verschoben haben, wechselt ein Schalter oben auf der Karte zwischen **Eigenes Layout · 2 verschoben** und **Ursprüngliches Layout**: Das ursprüngliche Layout ist die Karte, wie OneUptime sie anordnet, und Ihr eigenes Layout bleibt erhalten, bis Sie zurückwechseln. **Layout zurücksetzen** verwirft es.

### Die Karte als PDF exportieren

**PDF exportieren**, oben auf der Karte, lädt die Karte, die Sie gerade sehen, als PDF herunter, das Sie an eine Bewertung, einen Änderungsantrag oder eine Vorfallnachbesprechung anhängen oder offline lesen können. Jede Ansicht der Gerätekarte hat es: **Gerätetopologie**, ein Standort auf der **Karte** und der Tab **Netzwerk** von **Topologie**.

Das PDF enthält:

- Die ganze Karte, nicht nur den Teil auf dem Bildschirm, als Vektoren gezeichnet, damit sie bei jedem Zoom scharf bleibt. Jedes Gerät hat seinen Namen, die Form für seinen Typ mit dem Symbol seiner Rolle darin und die Farbe für seinen Status (Up, Down oder Unknown). Jede Verbindung ist in ihrem Zustand gezeichnet, und Geräte ohne Verbindungen sind unter **Mit nichts verknüpft** gruppiert.
- Ihre Sicht darauf: das gewählte Layout, die Geräte, die Sie verschoben haben, und Ihre Filter — ausgeblendete Knotentypen, das Endpunkt-VLAN, ein Integritätsfilter oder eine Suche, die die nicht passenden Geräte abblendet. Die Kopfzeile sagt, welche Filter aktiv waren.
- Die Legende und eine Kopfzeile mit dem Projekt, dem Standort und dem Zeitpunkt des Exports.
- Zwei Tabellen: jedes Gerät (Typ, Art, Status, Hersteller und Modell, Adresse, Schnittstellen und Anzahl der Verbindungen) und jede Verbindung (der Port an jedem Ende, ihr Zustand, ihre Auslastung und wie sie gefunden wurde).

Ein kleiner Standort passt auf eine A4-Seite. Ein größeres Netzwerk bekommt eine größere erste Seite, damit Gerätenamen beim Hineinzoomen lesbar bleiben, und die Tabellen folgen auf A4-Seiten. Das PDF ist immer hell, welches Design Sie auch verwenden, und wird in Ihrem Browser aus der Karte auf dem Bildschirm erstellt. Sein Text ist auf Englisch: Namen in Schriften, die seine eingebaute Schriftart nicht darstellen kann, etwa Chinesisch, Japanisch oder Kyrillisch, werden ersetzt, und das PDF sagt das.

### Ping und Traceroute von der Karte

Ein Klick auf ein verwaltetes Gerät auf der Karte öffnet seine Seitenleiste, und deren Abschnitt **Konnektivität** beantwortet die zwei Fragen, die meist auf „ist es erreichbar?“ folgen: Wie lief es bisher, und kann ich es gerade erreichen?

- **Round-Trip-Zeit, letzte Stunde** ist ein kleines Diagramm der Ping-Round-Trip-Zeit des Geräts aus seinen eigenen Abfragen, mit dem aktuellen, dem durchschnittlichen und dem Spitzenwert darunter und dem schlechtesten Paketverlust der Stunde daneben. **Metriken öffnen** öffnet die **Metriken**-Seite des Geräts. Ein Gerät, das in der letzten Stunde nicht angepingt wurde, zeigt **Keine Ping-Daten in der letzten Stunde.**
- **Ping** sendet fünf ICMP-Echo-Anfragen an das Gerät und meldet, ob es geantwortet hat, die minimale, durchschnittliche und maximale Round-Trip-Zeit, den Jitter und den Paketverlust. Ein Gerät, das auf einige davon antwortet, wird als erreichbar gemeldet, mit Paketverlust.
- **Traceroute** meldet den Weg von der Sonde zum Gerät Hop für Hop — die Hop-Nummer, den antwortenden Host und seine Round-Trip-Zeit —, wobei Hops mit Zeitüberschreitung als `* * *` markiert sind und, wenn die Route das Gerät nicht erreicht hat, der Hop genannt wird, an dem sie abbrach.

Beide laufen von der zugewiesenen Sonde des Geräts, nicht vom OneUptime-Server, die Antwort ist also die Sicht von dort, wo das Gerät tatsächlich überwacht wird. Die Sonde holt die Anfrage innerhalb von etwa zehn Sekunden ab, und das Ergebnis erscheint, sobald sie zurückmeldet. Hat die Sonde nach zwei Minuten nicht geantwortet, sagt die Seitenleiste das und schlägt vor zu prüfen, ob die Sonde online ist und eine Version mit Diagnosefunktion ausführt. Ein Gerät ohne Sonde zeigt statt der Schaltflächen einen Hinweis auf seine **Einstellungen**-Seite. Eine Diagnose auszuführen braucht die Berechtigung **Create Network Device Diagnostic**, die Projektmitglieder haben; ohne sie sind die Schaltflächen ausgeblendet, das Round-Trip-Diagramm wird aber weiter angezeigt.

Ergebnisse werden zwei Tage aufbewahrt und dann gelöscht. Dieselben Werkzeuge stehen in der Übersicht des Geräts in der Karte **Konnektivität** direkt unter seinem Status und seinen offenen Vorfällen und Warnungen, für den Fall, dass Sie beim Gerät statt bei der Karte ankommen. **Ping** und **Traceroute** sitzen in der Kopfzeile der Karte, und neben dem Round-Trip-Diagramm zeigt **Letzte Prüfung** den letzten Ping oder Traceroute des Geräts aus der letzten Stunde, Ihren oder den eines Teammitglieds: wie lange er her ist, wer ihn ausgeführt hat und was er ergeben hat. Eine Prüfung, die noch auf ihre Sonde wartet, wird beim Öffnen der Seite aufgegriffen, und ihr Ergebnis erscheint, sobald die Sonde zurückmeldet. Ohne die Berechtigung sind die Schaltflächen ausgeblendet, die letzte Prüfung wird aber weiter angezeigt.

### Nur angepingte Geräte und ihr Switch-Port

Eine Kasse, ein Mobilteil, ein Kiosk oder eine Kamera spricht weder LLDP noch CDP, nichts, was sie meldet, kann sie also auf der Karte platzieren. Ihr Switch weiß es aber: Jeder abgefragte Switch meldet seine Forwarding-Tabelle, welche MAC er an welchem Port gelernt hat, und die Karte zeichnet damit das Kabel des Geräts, vom Switch zum eigenen Knoten des Geräts, mit dem Port und dem VLAN, an dem es gelernt wurde. Die Verbindung wird bei jedem Laden der Karte aus dem letzten Walk ermittelt, wenn das Gerät also an einen anderen Port oder Switch wandert, folgt die Karte bei der nächsten Abfrage.

Dafür muss die Karte wissen, welche gelernte MAC die des Geräts ist. Es gibt zwei Wege, und Sie brauchen selten einen davon von Hand:

- Aus einer ARP-Tabelle: Wenn ein Router am Standort, oder ein beliebiges abgefragtes Gerät, dessen Walk eine ARP-Tabelle liefert, **Verbundene Endpunkte erfassen** an hat, ordnet die Tabelle jeder Adresse eine MAC zu, und ein registriertes Gerät, dessen Hostname diese Adresse ist, bekommt seine **MAC-Adresse** eingetragen. Eine so gelernte MAC wird korrigiert, wenn ein späterer Walk die Adresse einer anderen MAC zuordnet; eine von Ihnen eingegebene MAC wird nie angefasst. Geräte, die über ihre IP-Adresse registriert sind, wie die Erkennung sie importiert, brauchen nichts weiter.
- Durch Eingeben: Setzen Sie die **MAC-Adresse** am Gerät, auf seiner **Einstellungen**-Seite oder in der Karte der Übersicht, wenn sein Hostname ein DNS-Name ist oder am Standort kein Router abgefragt wird. Jede der üblichen Schreibweisen wird akzeptiert.

Der Switch, an dem das Gerät hängt, braucht **Verbundene Endpunkte erfassen** ebenfalls an: Von dort kommt der Port. Adressen werden innerhalb des Standorts des Geräts zugeordnet, da jede Filiale eine `10.0.0.5` hat; eine MAC passt unabhängig vom Standort.

Eine [Meraki-Verbindung](/docs/monitor/network-traffic#cisco-meraki-ohne-netflow) erledigt all das, ohne dass etwas einzuschalten ist. Die Client-Liste von Meraki sagt, an welchem Switch und Port jeder Client hängt, daher wird ein Gerät platziert, sobald dieser Switch hier ein Netzwerkgerät am selben Standort ist. Die Liste gibt dem Gerät auch seine MAC-Adresse, und wie Meraki einen Client nennt, ist der Name des Geräts unter **Erkannte Geräte** und auf der Karte, sofern Sie ihm keine eigene Klassifizierung geben. Sie wird alle zwei Stunden gelesen, ein neues Gerät kann also so lange brauchen, bis es erscheint. Solange Meraki einen Client meldet, hat sein Port Vorrang vor einer abgefragten Forwarding-Tabelle, weil Meraki einen Access-Port von einem Uplink unterscheiden kann. Ein WLAN-Client wird nur dann an seinem Access Point platziert, wenn er hier ein Gerät ist: Die Telefone in einem Gastnetz bleiben von der Karte fern.

Die Übersicht des Geräts hat eine Karte **Verbunden mit**, die Switch, Port und VLAN nennt. Meldet ein Switch, Router oder eine Firewall seine Nachbarn per LLDP oder CDP, stehen dort stattdessen diese: der eigene Port, der Nachbar (ein Link, wenn er hier ein Gerät ist) und der Port am anderen Ende, daneben **Karte öffnen**. Auf der Karte zeigt die Seitenleiste des Geräts dasselbe unter **Verbunden mit**, und die Seitenleiste der Verbindung sagt, dass sie aus der Forwarding-Tabelle des Switches gelernt wurde. Die Eltern-Kind-Ansicht zeichnet das Gerät unter seinem Switch. Eine Verbindung, die Sie für dasselbe Paar unter **Geräteverbindungen** von Hand gezeichnet haben, verschmilzt mit der gelernten, statt sie zu verdoppeln: Der gelernte Port ersetzt einen vertippten, und ein Elternteil, das Sie an der von Hand gezeichneten Verbindung festgelegt haben, bleibt erhalten.

![Eltern-Kind-Topologieansicht, die eine nur angepingte Kasse über eine gelernte Verbindung unter ihrem Switch zeichnet](/docs/static/images/NetworkTopologyLearnedLink.png)

![Die Seitenleiste der Verbindung erklärt, dass der Switch die MAC-Adresse des Geräts an Port Gi0/4 gelernt hat](/docs/static/images/NetworkTopologyLearnedLinkDrawer.png)

![Die Karte Verbunden mit in der Übersicht eines Geräts nennt Switch, Port und VLAN](/docs/static/images/NetworkDeviceConnectedToCard.png)

## Bewährte Vorgehensweisen

- **Registrieren Sie alles und fügen Sie Anmeldedaten hinzu, wo Sie können.** Ein Gerät ohne SNMP-Anmeldedaten hat trotzdem einen Status, einen Standort und einen Platz auf der Karte, lassen Sie also nichts weg, während Sie einen Community-String suchen.
- **Legen Sie Überwachungsstandards an Ihren Standorten fest.** Eine Standardsonde und ein Standard-Anmeldedatenprofil pro Standort bedeuten, dass ein neues Gerät allein mit seiner Adresse hinzugefügt werden kann und das Rotieren der Anmeldedaten eines Standorts eine Bearbeitung ist.
- **Bevorzugen Sie Anmeldedatenprofile vor Anmeldedaten pro Gerät und SNMPv3 vor v2c.** Das Rotieren eines Community-Strings betrifft dann ein Profil statt Hunderter Geräte, und v3 bringt Authentifizierung und Verschlüsselung.
- **Erst erkennen, dann importieren.** Ein Erkennungsscan ist schneller und weniger fehleranfällig als das Hinzufügen von Hand, und alles, was er findet, wird ab dem Import abgefragt.
- **Schreiben Sie die Warnungen einer Flotte als Richtlinie fest.** Eine Richtlinie deckt die Geräte ab, die Sie gleich erkennen werden, ebenso wie die, die Sie haben; von Hand gebaute Monitore decken nur die ab, die Sie hatten.
- **Registrieren Sie Geräte mit der Adresse, von der sie Traps senden**, oder führen Sie diese Adresse unter **Weitere Adressen**: Traps werden über die Quell-IP zugeordnet.
- **Lassen Sie das Schnittstellen-Walking bei Switches und Routern an und schalten Sie Verbundene Endpunkte erfassen bei den Switches und dem Router jedes Standorts ein.** Der Schnittstellen-Walk speist Schnittstellenwarnungen, Auslastung und die Karte; die Endpunkt-Walks setzen jedes nur angepingte Gerät an den Port, an dem es steckt.
- **Behalten Sie die Überschreibung mit gebundenem Monitor Geräten vor, die keine Sonde erreichen kann.** Sie schaltet die Abfrage ab und damit Schnittstellen, Inventar und die eigenen Metriken des Geräts.

## Fehlerbehebung

:::details Ein Gerät bleibt auf Ausstehend
Ein Gerät zeigt **Ausstehend**, solange noch nichts über es berichtet hat. Lesen Sie den Zusatz neben dem Status:

- **Abfrage aus**: Schalten Sie **Abfrage aktiviert** wieder ein. Bis dahin fragt nichts das Gerät ab.
- **Keine Sonde**: Weisen Sie eine Sonde zu. Bis dahin fragt nichts das Gerät ab.
- **Kein Monitor**: Das Gerät nutzt die [Überschreibung mit gebundenem Monitor](#die-überschreibung-mit-gebundenem-monitor), und nichts ist gebunden. Binden Sie einen Monitor oder verwenden Sie **Switch to Probe Polling**, damit seine Sonde es anpingt.
- Gar kein Zusatz: Das Gerät hat eine Sonde und wartet auf seine erste Abfrage. In einer großen Flotte verteilt eine Sonde pro Zyklus eine begrenzte Zahl von Geräten, die erste Abfrage kann also länger dauern als das Intervall des Geräts.

Ein nur angepingtes Gerät bleibt auch dann auf Ausstehend, wenn seine Sonde keine Pings senden kann und das Gerät auch auf TCP-Port `80` nicht antwortet. Die Seite der Sonde sagt unter **Selbstprüfungen**, ob sie es kann und warum nicht.

Wenn ein nur angepingtes Gerät stundenlang auf Ausstehend bleibt, während Geräte mit Anmeldedaten auf derselben Sonde in Ordnung sind, prüfen Sie die Version dieser Sonde. Eine Sonde aus der Zeit vor der Ping-zuerst-Abfrage kann ein Gerät nicht anpingen, und ihr ein Gerät ohne Anmeldedaten zu geben, würde sie mit einer Standard-Community abfragen und ein gesundes Gerät als ausgefallen melden lassen. Der Server hält deshalb nur angepingte Geräte von einer alten Sonde zurück und protokolliert pro Stapel eine Warnung, die die Sonde und die Zahl der zurückgehaltenen Geräte nennt. Diese Geräte bleiben auf Ausstehend, sichtbar wartend und nie fälschlich ausgefallen, bis die Sonde aktualisiert ist; dann melden sie beim nächsten Zyklus, ohne dass sonst etwas zu tun ist.
:::

:::details Ein Gerät ist Up, aber mit „SNMP schlägt fehl“ markiert
Das Gerät antwortet auf Ping, sein SNMP-Walk aber nicht. In der Reihenfolge der Wahrscheinlichkeit:

- Die Anmeldedaten sind falsch oder wurden rotiert. Prüfen Sie die [Anmeldedatenkette](#snmp-anmeldedaten-und-anmeldedatenprofile): Die eigenen Anmeldedaten des Geräts haben Vorrang vor seinem Profil, das Vorrang vor dem seines Standorts hat.
- SNMP ist auf dem Gerät nicht aktiviert, oder der Agent ist gestoppt.
- Eine ACL oder Firewall blockiert UDP 161 von der Sonde.
- Bei v3 passt der Benutzername, das Authentifizierungsprotokoll oder der Schlüssel, das Datenschutzprotokoll oder der Schlüssel oder die Sicherheitsstufe nicht zum Gerät.

Das Gerät behält in der Zwischenzeit seine letzten Schnittstellen und sein Inventar: Sie sind eingefroren, nicht gelöscht, und genau das sagt Ihnen die Markierung.
:::

:::details Die Spalte Schnittstellen zeigt „Kein SNMP“
Das Gerät wurde abgefragt, und es wurde kein Walk versucht, weil nirgendwo in seiner Kette brauchbare Anmeldedaten gefunden wurden. Fügen Sie Anmeldedaten auf dem Gerät hinzu, verweisen Sie es auf ein Anmeldedatenprofil oder legen Sie an seinem Standort ein Standardprofil fest. Für ein Telefon, eine Kamera oder eine PDU ist das ein normaler Zustand: Nicht jedes Gerät muss abgefragt werden.
:::

:::details Schnittstellen erscheinen nicht bei einem Gerät mit Anmeldedaten
- Prüfen Sie, ob **Schnittstellen abfragen** in den Abfrageeinstellungen des Geräts an ist.
- Prüfen Sie die Vorlagenvariable `{{interfaceWalkFailure}}` und die Protokolle des Monitors: Das Gerät schränkt den IF-MIB-Teilbaum für Ihre Anmeldedaten womöglich ein.
:::

:::details Ein nur angepingtes Gerät hängt nicht an seinem Switch
Die Karte zeichnet das Kabel eines nur angepingten Geräts aus der Forwarding-Tabelle seines Switches, wofür drei Dinge zusammenpassen müssen:

- Der Switch erfasst Endpunkte: **Verbundene Endpunkte erfassen** an in seinen Abfrageeinstellungen, mit Anmeldedaten, mit denen der Walk gelingt. Die Übersicht des Geräts zeigt eine Karte **Verbunden mit**, sobald ein Switch es gelernt hat.
- Die MAC des Geräts ist bekannt: Seine **MAC-Adresse** ist gesetzt, oder ein Router am Standort erfasst Endpunkte, und der Hostname des Geräts ist die Adresse, die die ARP-Tabelle dieses Routers zuordnet. Ein über einen DNS-Namen registriertes Gerät ohne MAC kann nicht zugeordnet werden; geben Sie die MAC also ein.
- Derselbe Standort: Eine Adresse wird nur einem Gerät am selben Standort wie der Switch zugeordnet, der sie gelernt hat. Ein Gerät ohne Standort wird über die Adresse nur zugeordnet, wenn auch dieser Switch keinen Standort hat; ist der Switch an einem Standort, setzen Sie das Gerät an denselben. Eine MAC passt unabhängig vom Standort.

Der Drawer des Geräts auf der Karte sagt, was davon fehlt. In einem Meraki-Netzwerk ersetzt die Client-Liste von Meraki die ersten beiden Punkte: Prüfen Sie, ob der Switch hier ein Netzwerkgerät am selben Standort ist, und rechnen Sie mit zwei Stunden, bis ein neues Gerät erscheint.

Hängt das Gerät hinter einem nicht verwalteten Switch oder einem Hub, lernt der verwaltete Switch jede MAC dahinter an einem Port, und das ist der Port, den die Karte zeichnet: die physische Wahrheit aus Sicht des verwalteten Switches.
:::

:::details Nur einige erkannte Geräte wurden importiert
Ein Import aus **Ergebnisse prüfen** beantwortet das in seinem letzten Schritt: Jeder Host, den er nicht importiert hat, und jedes Gerät, das er ohne seinen Monitor importiert hat, steht unter dem Grund, und ein erneuter Versuch versucht nur die fehlgeschlagenen Hosts noch einmal. Um ihn später zu sehen, klicken Sie beim Scan auf **Ergebnisse prüfen** und dann auf **Ergebnisse anzeigen**.

Bei einer Regel für den automatischen Import beantwortet das der Laufbericht, im Dialog, der sich am Ende eines Laufs öffnet, statt in einem Protokoll. Ein Lauf, der an seinem Stapellimit stoppte, sagt das und nennt, was übrig ist: Drücken Sie erneut **Regel ausführen**, und er setzt dort fort, wo er stoppte. Ein Lauf, der fertig wurde, aber weniger Hosts übernommen hat als erwartet, sagt, wo der Rest geblieben ist: durch eine Ausschlussregel ausgeschlossen, unter dieser Adresse bereits registriert oder von den Kriterien der Regel nicht erfasst.

Wenn die Geräte alle da sind, die Monitore aber nicht: Geräte und Monitore sind getrennte Arbeit, eine Regel, die ihre Monitor-Vorlage bekam, nachdem ihre Geräte importiert waren, meldet also keine importierten Geräte und nur angelegte Monitore. Das ist die Regel, die genau die verbliebene Arbeit tut, kein fehlgeschlagener Import; siehe [Automatisch importieren mit Regeln für den automatischen Import](#automatisch-importieren-mit-regeln-für-den-automatischen-import).
:::

:::details Eine SNMP-Tabelle zeigt keine Zeilen
- Das Gerät hat unter diesen Spalten-OIDs nichts zurückgegeben. Fragen Sie eine aus dem Netzwerk der Sonde ab (`snmpwalk -v2c -c <community> <device> <column OID>`): Eine Spalte, die das Gerät nicht implementiert, hat keine Zeilen.
- Die SNMP-Ansicht Ihrer Anmeldedaten enthält diesen Teilbaum womöglich nicht; ein eingeschränkter v3-Benutzer sieht oft nur die Systemgruppe und IF-MIB.
- Der Sophos-Tunnelstatus braucht SFOS v20 oder neuer; die Client-Zahlen von Cambium zeigen vor Firmware 6.5.3 den Wert 0.
- Eine WLAN-Tabelle bleibt leer, bis SNMP dort eingeschaltet ist, wo der Hersteller es festlegt (siehe [Unterstützte WLAN-Hersteller](#unterstützte-wlan-hersteller)); Juniper-Mist-Access-Points und die AOS-10-Access-Points von Aruba Central antworten überhaupt nicht auf SNMP.
- Eine Tabelle, die unter **Waiting for the first walk** aufgeführt ist, wurde noch nicht abgefragt; sie erscheint nach der nächsten erfolgreichen SNMP-Abfrage des Geräts.
:::

:::details Die Karte Transceiver erscheint nicht
- Das Gerät meldet keine Optiken, oder keine, die es per SNMP bereitstellt. Fragen Sie ENTITY-SENSOR-MIB aus dem Netzwerk der Sonde ab (`snmpwalk -v2c -c <community> <device> 1.3.6.1.2.1.99.1.1.1.1`): Keine Zeilen bedeutet, dass der Agent Sensoren nicht auf diesem Weg meldet.
- **Schnittstellen abfragen** ist in den Abfrageeinstellungen des Geräts aus: Transceiver werden mit dem Schnittstellen-Walk gelesen und den Ports zugeordnet, die er findet.
- Die SNMP-Ansicht Ihrer Anmeldedaten enthält womöglich ENTITY-MIB oder die Transceiver-Tabelle des Herstellers nicht; ein eingeschränkter v3-Benutzer sieht oft nur die Systemgruppe und IF-MIB.
- Ein Cambium-cnMatrix-Switch meldet seine Transceiver ab Firmware 4.5.
:::

:::details Traps kommen nicht an
- Veröffentlichen und erlauben Sie UDP 162 bis zur Sonde, oder den Port in `PROBE_SNMP_TRAP_RECEIVER_PORT`.
- Prüfen Sie, ob der Hostname des Geräts, oder eine seiner **Weitere Adressen**, die Adresse ist, von der es Traps sendet: So werden Traps Geräten zugeordnet.
- Prüfen Sie die Seite und die Protokolle der Sonde auf Bind-Fehler: Port belegt oder keine Rechte für einen Port unter 1024.
:::

:::details SNMPv3-Traps werden abgelehnt
- Öffnen Sie **Monitore → Einstellungen → Sonden** und wählen Sie die Sonde: Ihre Karte **SNMP-Traps** listet jede abgelehnte Quelle mit ihrem Grund und dem, was zu ändern ist.
- Der SNMPv3-Benutzer muss zu einem Gerät gehören, das dieser Sonde zugewiesen ist: zu seinen eigenen Anmeldedaten, seinem Anmeldedatenprofil oder dem Standardprofil seines Standorts. Ein Benutzer auf einem Gerät, das einer anderen Sonde zugewiesen ist, zählt nicht.
- Ein Inform braucht außerdem die Engine-ID der Sonde, die auf derselben Karte steht. Ein Gerät, dem eine falsche gegeben wurde, wird als an eine andere Engine-ID sendend aufgeführt.
- Auf einer globalen Sonde gibt es keine solche Karte: Die Seiten **Übersicht** und **Protokolle** jedes Geräts listen die Ablehnungen auf, die von ihm kamen, auch bei einem über seinen DNS-Namen hinzugefügten Gerät.
- Nach einer Änderung übernimmt die Sonde die neuen Benutzer innerhalb einer Minute.
:::

:::details SNMP aus dem Netzwerk der Sonde testen
Bevor Sie einem Gerät Anmeldedaten hinzufügen, testen Sie sie mit den Kommandozeilenwerkzeugen aus dem eigenen Netzwerk der Sonde:

:::tabs
@tab SNMP v2c
```bash
snmpget -v2c -c public 192.168.1.1 1.3.6.1.2.1.1.1.0
```
@tab SNMPv3
```bash
snmpget -v3 -u username -l authPriv -a SHA -A authpassword -x AES -X privpassword 192.168.1.1 1.3.6.1.2.1.1.1.0
```
:::

Eine Antwort mit der Beschreibung des Geräts bedeutet, dass die Sonde es mit diesen Anmeldedaten abfragen kann.

Sobald das Gerät hinzugefügt ist, führt seine Seite **SNMP-Walk** diesen Test für Sie von der Sonde aus durch, mit den Anmeldedaten, die OneUptime für das Gerät hinterlegt hat, und listet alles, worauf das Gerät antwortet: siehe [OIDs mit einem SNMP-Walk finden](#oids-mit-einem-snmp-walk-finden).
:::

## Nächste Schritte

:::cards
- [Netzwerkstandorte](/docs/monitor/network-sites): Geräte zu Orten gruppieren und ihre Integrität den Baum hinauf zusammenfassen.
- [Netzwerkverkehr](/docs/monitor/network-traffic): Aus den Flow-Datensätzen Ihrer Geräte sehen, wer mit wem spricht.
- [Netzwerkereignisse](/docs/monitor/network-events): Sehen, was Ihre Geräte in ihrem Syslog melden, und dafür Warnungen einrichten.
- [Leitfäden für Netzwerkhersteller](/docs/monitor/network-vendor-guides): Sophos, Extreme und Cambium, von Anfang bis Ende.
- [Paketmitschnitt](/docs/probe/packet-capture): Pakete auf der Sonde eines Geräts für Wireshark mitschneiden.
:::
