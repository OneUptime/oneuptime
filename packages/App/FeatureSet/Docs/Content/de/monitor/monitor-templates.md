# Monitorvorlagen

Eine Monitorvorlage ist eine gespeicherte Monitorkonfiguration (ein Typ, Kriterien, ein Intervall, Beschriftungen und Standardwerte für benutzerdefinierte Felder), aus der Sie mit einem Klick Monitore erstellen. Monitore, die daraus erstellt oder damit verknüpft wurden, bleiben verbunden: Ändern Sie die Vorlage und synchronisieren Sie die Änderung dann auf alle. Verwenden Sie Vorlagen, wenn sich viele Monitore gleich verhalten sollen, etwa dieselbe Integritätsprüfung für jeden Dienst oder dieselben API-Prüfungen in Produktion und Staging.

:::cards
- [Eine Vorlage erstellen](#eine-vorlage-erstellen): Vier Schritte, wie bei Monitor erstellen.
- [Monitore daraus erstellen](#monitore-aus-einer-vorlage-erstellen): Ein Klick, oder vorhandene Monitore verknüpfen.
- [Änderungen synchronisieren](#änderungen-auf-verknüpfte-monitore-synchronisieren): Was jede Synchronisierungsschaltfläche kopiert.
- [Monitore zu einer anderen Vorlage verschieben](#monitore-zu-einer-anderen-vorlage-verschieben): Eine bessere Vorlage, und jeder Monitor behält seinen Verlauf.
- [Werte pro Monitor behalten](#werte-pro-monitor-behalten): Ein Ziel oder Header vor einer Synchronisierung schützen.
:::

## So funktionieren Vorlagen

Eine Vorlage überwacht selbst nichts. Monitore werden aus ihr erstellt oder mit ihr verknüpft, und die Seite der Vorlage listet sie als **Verknüpfte Monitore** auf. Wenn Sie die Vorlage ändern, ändert sich an diesen Monitoren nichts, bis Sie synchronisieren: Jede Synchronisierungsschaltfläche kopiert einen Teil der Vorlage auf jeden verknüpften Monitor. Was ein Monitor überwacht, etwa seine Adresse, bleibt sein eigenes, ebenso die Felder, die Sie schützen.

```mermaid title="Eine Vorlage und ihre verknüpften Monitore"
flowchart TB
    template["Monitorvorlage"] -->|"Monitor erstellen"| created["Aus der Vorlage<br/>erstellter Monitor"]
    existing["Monitor, den Sie<br/>schon hatten"] -->|"Bestehende Monitore<br/>verknüpfen"| template
    template -.->|"Schaltflächen zum<br/>Synchronisieren"| linked
    subgraph linked["Verknüpfte Monitore"]
        direction LR
        created
        existing
    end
```

## Bevor Sie beginnen

- **Eine Rolle, die Vorlagen erstellen darf**: Projektinhaber, Projektadministrator, Projektmitglied, Monitor-Administrator oder Monitor-Mitglied oder eine benutzerdefinierte Rolle mit der Berechtigung Create Monitor Template. Eine Vorlage zu ändern erfordert dieselben Rollen oder die Berechtigung Edit Monitor Template.
- **Die Berechtigung, die verknüpften Monitore zu aktualisieren.** Eine Synchronisierung schreibt in Ihrem Namen in jeden verknüpften Monitor und überspringt die Monitore, die Ihre Berechtigungen nicht abdecken.

## Eine Vorlage erstellen

:::steps
### Vorlagen öffnen

Gehen Sie zu **Monitore → Einstellungen → Vorlagen** und klicken Sie auf **Monitorvorlage erstellen**.

### Die Vorlage benennen

Geben Sie unter **Vorlageninformationen** einen **Vorlagenname** ein, etwa `Production API Health`. Eine **Vorlagenbeschreibung** ist optional. Klicken Sie dann auf **Weiter**.

### Die Standardwerte des Monitors festlegen

Wählen Sie unter **Überwachungs-Standardwerte** den **Monitortyp**, mit derselben Auswahl wie bei Monitor erstellen. Geben Sie optional einen **Standard-Überwachungsname** ein; bleibt er leer, wird jeder Monitor nach der Ressource benannt, die er überwacht. **Standard-Überwachungsbeschreibung** und **Beschriftungen** warten unter **Weitere Felder**. Klicken Sie auf **Weiter**.

### Die Kriterien und das Intervall festlegen

Füllen Sie unter **Kriterien** aus, was geprüft wird, und die Kriterien, wie bei [Monitor erstellen](/docs/monitor/create-monitor#kriterien). Mit der Karte **Einstellungen für die Vorlagensynchronisierung** oben schützen Sie Felder vor Synchronisierungen (siehe [Werte pro Monitor behalten](#werte-pro-monitor-behalten)). Bei einem Monitortyp, den Sonden prüfen, fragt der letzte Schritt, **Intervall**, nach dem **Überwachungsintervall**. Klicken Sie auf dem letzten Schritt auf **Monitorvorlage erstellen**.
:::

Die Vorlage wird der Liste hinzugefügt. Öffnen Sie sie, um ihre Seite mit einer Karte pro Teil zu sehen: **Vorlageninformationen**, **Überwachungs-Standardwerte**, **Kriterien**, **Überwachungsintervall** (mit **Minimale Sonden-Übereinstimmung**), **Beschriftungen**, **Standardwerte für benutzerdefinierte Felder** (wenn das Projekt benutzerdefinierte Monitorfelder hat) und **Verknüpfte Monitore**. Jeden Teil ändern Sie auf seiner eigenen Karte, zum Beispiel mit **Kriterien bearbeiten** oder **Intervall bearbeiten**.

## Monitore aus einer Vorlage erstellen

- **Neuer Monitor.** Klicken Sie in der Liste in der Zeile der Vorlage auf **Monitor erstellen** oder auf ihrer Seite auf **Überwachung aus Vorlage erstellen**. **Monitor erstellen** öffnet sich mit dem Typ und den Einstellungen der Vorlage; ändern Sie, was nötig ist, und erstellen Sie ihn dann. Der neue Monitor ist mit der Vorlage verknüpft.
- **Monitore, die Sie schon haben.** Klicken Sie unter **Verknüpfte Monitore** auf **Bestehende Monitore verknüpfen** und wählen Sie sie aus. Ist **Kriterien und Intervall der Vorlage verwenden** eingeschaltet, übernehmen sie beim Verknüpfen die Kriterien, das Intervall und die Sondenübereinstimmung der Vorlage; ausgeschaltet behalten sie ihre Einstellungen, bis Sie synchronisieren. In beiden Fällen behält jeder, was er überwacht, etwa seine Adresse. Ein Monitor, der mit einer anderen Vorlage verknüpft ist, wechselt zu dieser.

Werte, die unter **Standardwerte für benutzerdefinierte Felder** gesetzt sind, werden in jeden aus der Vorlage erstellten Monitor geschrieben, auch in Monitore, die Regeln für den automatischen Import und Warnungsrichtlinien aus ihr erstellen.

## Änderungen auf verknüpfte Monitore synchronisieren

Eine Vorlage zu bearbeiten ändert nur die Vorlage. Um eine Änderung auf die verknüpften Monitore zu kopieren, verwenden Sie die Synchronisierungsschaltfläche auf der Karte, die Sie geändert haben. Jede Schaltfläche nennt, wie viele Monitore sie erreicht, etwa **Kriterien mit 3 verknüpften Monitoren synchronisieren**, und ist ausgegraut, solange nichts verknüpft ist. Eine Synchronisierung lässt sich nicht rückgängig machen.

| Schaltfläche | Kopiert auf jeden verknüpften Monitor | Lässt unverändert |
| --- | --- | --- |
| **Kriterien mit verknüpften Monitoren synchronisieren** | Die Kriterien und die Schritteinstellungen, etwa Anfrage-Header und Zeitlimits, außer geschützten Feldern | Was jeder Monitor überwacht, das Überwachungsintervall, die minimale Sondenübereinstimmung, den Namen, die Beschreibung, die Beschriftungen und die Werte benutzerdefinierter Felder |
| **Intervall mit verknüpften Monitoren synchronisieren** | Das Überwachungsintervall und die minimale Sondenübereinstimmung | Die Kriterien, den Namen, die Beschreibung, die Beschriftungen und die Werte benutzerdefinierter Felder |
| **Beschriftungen mit verknüpften Monitoren synchronisieren** | Die Beschriftungen, und sonst nichts | Alles andere |
| **Benutzerdefinierte Felder mit verknüpften Monitoren synchronisieren** | Die benutzerdefinierten Felder, für die die Vorlage einen Standardwert hat, anstelle dessen, was jeder Monitor hatte | Benutzerdefinierte Felder, die die Vorlage leer lässt, und alles andere |

Um einen einzelnen Monitor zu synchronisieren, klicken Sie in seiner Zeile unter **Verknüpfte Monitore** auf **Aus Vorlage synchronisieren**. Das kopiert die Kriterien und Schritteinstellungen (außer geschützten Feldern), das Überwachungsintervall, die minimale Sondenübereinstimmung und die Beschriftungen und lässt das, was der Monitor überwacht, seinen Namen, seine Beschreibung und die Werte seiner benutzerdefinierten Felder unverändert. Um einen Monitor zu trennen, siehe [Verknüpfung von Monitoren mit einer Vorlage aufheben](#verknüpfung-von-monitoren-mit-einer-vorlage-aufheben).

Was ein Monitor überwacht, ist seine Adresse mit ihrem Port oder die Domain, die Datenbank, der Host oder der Cluster, um den es geht. In der Bestätigung einer Synchronisierung ist **Behalten, was jeder Monitor überwacht** eingeschaltet; schalten Sie es aus, um auch das Ziel der Vorlage auf die Monitore zu kopieren, zum Beispiel wenn alle eine neue Adresse prüfen sollen.

Eine Synchronisierung aller verknüpften Monitore läuft auf dem Server und zeigt ihren Fortschritt: wie viele Monitore aktualisiert wurden, wie viele bereits aktuell waren, was ausgelassen wurde und warum, und die offenen Vorfälle und Warnungen, die sie behoben hat. Das Schließen des Dialogs hält sie nicht an: Die Seite der Vorlage zeigt eine Synchronisierung, die noch läuft.

Nimmt eine Synchronisierung die Kriterien weg, die einen offenen Vorfall oder eine offene Warnung eröffnet haben, wird dieser oder diese behoben, sofern sie sich automatisch beheben sollten: Ohne diese Kriterien könnte nichts sie mehr beheben. Ihre Zeitleiste nennt den Grund, und die Zusammenfassung sagt, wie viele behoben wurden. Dasselbe tut eine Synchronisierung, die die Kriterien behält, den Vorfall oder die Warnung aber aus ihnen herausnimmt. Ein Vorfall oder eine Warnung bleibt offen, solange die Kriterien der Vorlage ihn oder sie noch enthalten, und einer, der von Hand behoben werden soll, bleibt Ihnen überlassen. Bearbeiten Sie die Kriterien eines Monitors selbst, im Dashboard, über die API oder mit Terraform, geschieht dasselbe.

### Sehen, welche Monitore abweichen

Nach einer Änderung an der Vorlage oder an den eigenen Kriterien oder dem Intervall eines Monitors weichen beide voneinander ab. OneUptime sagt es, bis sie wieder gleich sind:

- **Auf der Seite der Vorlage**, über der Karte mit den Kriterien oder dem Intervall: wie viele verknüpfte Monitore abweichen, ihre Namen, wenn es fünf oder weniger sind, und die Synchronisierungsschaltfläche.
- **Auf der Seite des Monitors**, über seinen Kriterien unter **Kriterien** und über seinem Intervall unter **Sonden & Intervall**: der Name der Vorlage und **Aus Vorlage synchronisieren**, das nur diesen Teil auf diesen Monitor kopiert.

Ein Monitor kann absichtlich abweichen, deshalb ändert sich nichts, bis Sie synchronisieren. Sein Name, seine Beschreibung, seine Beschriftungen, die Werte seiner benutzerdefinierten Felder und was er überwacht, zählen nicht als Unterschied.

## Monitore zu einer anderen Vorlage verschieben

Wenn eine bessere Vorlage eine andere ersetzt, verschieben Sie deren Monitore zu ihr, statt sie zu löschen. Jeder Monitor behält seinen Namen, seinen Statusverlauf, seine Beschriftungen, Eigentümer und Vorfälle und übernimmt die Kriterien der neuen Vorlage.

:::steps
### Die Monitore auswählen

Öffnen Sie die Vorlage, mit der sie jetzt verknüpft sind. Wählen Sie unter **Verknüpfte Monitore** die Monitore aus, oder alle. Sie können Monitore auch in der Monitorliste auswählen, gefiltert nach einer beliebigen Spalte.

### Die Monitore verschieben

Klicken Sie unter **Massenaktionen** auf **Zu einer anderen Vorlage verschieben** (in der Monitorliste auf **Mit Vorlage verknüpfen**). Wählen Sie die Vorlage aus.

### Die Einstellungen der Vorlage eingeschaltet lassen

Lassen Sie **Kriterien und Intervall der Vorlage verwenden** eingeschaltet, damit jeder Monitor die Kriterien, Schritteinstellungen, das Intervall und die Sondenübereinstimmung der Vorlage sofort übernimmt. Ausgeschaltet behält jeder seine eigenen, bis Sie synchronisieren. Bestätigen Sie dann.
:::

Was das Verschieben bewirkt:

- Kriterien, Intervall und Sondenübereinstimmung der Monitore werden durch die der Vorlage ersetzt. Ein offener Vorfall oder eine offene Warnung, die ihre alten Kriterien automatisch beheben sollten, wird behoben, und die neuen Kriterien eröffnen einen neuen Vorfall oder eine neue Warnung, wenn das Problem noch besteht. Jeder Monitor behält, was er überwacht, etwa seine Adresse, seine Datenbank oder sein Netzwerkgerät.
- Namen, Beschreibungen, Statusverlauf, Beschriftungen, Eigentümer, Werte benutzerdefinierter Felder und Verknüpfungen zu Vorfällen bleiben unverändert.
- Ein Monitor, den ein Import, eine Regel für den automatischen Import oder eine Netzwerk-Warnungsrichtlinie erstellt hat, behält die Vorlage, aus der er erstellt wurde. Diese Regel erstellt ihn nie wieder, und eine Warnungsrichtlinie gibt ihn frei: Sie löscht oder ersetzt ihn nicht mehr und gibt seinem Gerät keinen anderen Monitor, auch nicht, wenn die Richtlinie auf eine andere Vorlage umgestellt wird oder während sie ihre Monitore dorthin verschiebt.
- Ein Gerät hat aus jeder Vorlage einen Monitor. Hat ein Gerät bereits einen aus der neuen Vorlage für es erstellten Monitor, wird sein anderer Monitor ausgelassen, und die Änderung nennt den, der im Weg ist: Löschen Sie einen der beiden und verschieben Sie dann erneut.
- Ein Monitor mit einem anderen Typ als die Vorlage wird ausgelassen.

Die Änderung läuft auf dem Server, bis zu 10.000 Monitore auf einmal, und zeigt ihren Fortschritt: was verschoben wurde, was ausgelassen wurde und warum, und die offenen Vorfälle und Warnungen, die sie behoben hat. Das Schließen des Dialogs hält sie nicht an: Die Seite der Vorlage und die Monitorliste zeigen eine Änderung, die noch läuft, mit ihrem Fortschritt, und die Monitorliste zeigt eine Stunde lang auch eine abgeschlossene, die Monitore ausgelassen hat oder bei der Monitore fehlgeschlagen sind. Klicken Sie auf ihre Zeile, um sie wieder zu öffnen, mit **Fortschritt anzeigen**, solange sie läuft, und **Anzeigen, was geschehen ist**, sobald sie fertig ist. **Stoppen** hält sie vor dem nächsten Monitor an, und **Wiederholen** versucht es erneut mit den Monitoren, die fehlgeschlagen sind oder nicht erreicht wurden.

> [!TIP]
> Wird eine Regel für den automatischen Import auf eine andere Vorlage derselben Art umgestellt, bietet ihr Formular an, die Monitore ihrer Geräte zuerst dorthin zu verschieben, und die Regel verwendet die neue Vorlage, sobald sie verschoben sind, sodass kein Gerät einen zweiten Monitor bekommt. **Ohne Verschieben speichern** stellt die Regel sofort um: Jedes Gerät behält seinen Monitor und bekommt den der neuen Vorlage daneben.

## Verknüpfung von Monitoren mit einer Vorlage aufheben

Klicken Sie in der Zeile eines Monitors unter **Verknüpfte Monitore** auf **Verknüpfung mit der Vorlage aufheben**, oder wählen Sie dort oder in der Monitorliste Monitore aus und verwenden Sie **Verknüpfung mit der Vorlage aufheben** unter **Massenaktionen**. Wählen Sie, was die Monitore behalten:

| Auswahl | Was die Monitore danach tun |
| --- | --- |
| **Einstellungen behalten** | Sie prüfen und warnen weiter mit den Kriterien, die sie jetzt haben, als eigenständige Monitore, und erhalten keine Aktualisierungen der Vorlage mehr. |
| **Kriterien der Vorlage von ihnen entfernen** | Sie prüfen weiter, lösen aber keine Vorfälle oder Warnungen aus und setzen keinen Status, bis Sie sie wieder mit einer Vorlage verknüpfen. Ein offener Vorfall oder eine offene Warnung, die ihre Kriterien automatisch beheben sollten, wird behoben. |

In beiden Fällen behalten sie ihre Namen, ihren Statusverlauf, ihre Beschriftungen, Eigentümer und Vorfälle, und eine Regel, die sie erstellt hat, erstellt sie nie wieder.

## Eine Vorlage löschen

Eine Vorlage, aus der eine Netzwerk-Warnungsrichtlinie oder eine Regel für den automatischen Import Monitore bereitstellt, lässt sich nicht löschen: Richten Sie die Richtlinie oder die Regel zuerst auf eine andere Vorlage aus. Die Monitore einer Richtlinie ziehen mit um, und das Formular einer Regel bietet an, die Monitore ihrer Geräte zu verschieben. Sind Monitore mit der Vorlage verknüpft, fragt das Löschen, was mit ihnen geschehen soll:

- **Einstellungen behalten** (Standard): Das Löschen hebt ihre Verknüpfung auf, und sie prüfen und warnen weiter mit den Kriterien, die sie haben.
- **Kriterien dieser Vorlage von ihnen entfernen**: Bei jedem wird die Verknüpfung aufgehoben und seine Kriterien werden entfernt, wie oben, und dann wird die Vorlage gelöscht. Bleibt ein Monitor verknüpft, etwa einer, den Ihre Berechtigungen nicht abdecken, wird die Vorlage behalten, und der Dialog nennt, wie viele.

Um die Monitore stattdessen zu einer anderen Vorlage zu verschieben, verwenden Sie **Zu einer anderen Vorlage verschieben**, bevor Sie sie löschen.

## Werte pro Monitor behalten

Eine Kriteriensynchronisierung kopiert auch Schritteinstellungen wie Anfrage-Header und Zeitlimits, sofern Sie diese Felder nicht schützen. Schützen Sie ein Feld, damit jeder verknüpfte Monitor seinen eigenen Wert dafür behält. Schützen Sie auch, was die Monitore überwachen, etwa **Monitor-Ziel**, wenn keine Synchronisierung es je ersetzen darf.

:::steps
### Die Vorlage öffnen

Gehen Sie zu **Monitore → Einstellungen → Vorlagen** und öffnen Sie die Vorlage.

### Ihre Kriterien bearbeiten

Klicken Sie auf der Karte **Kriterien** auf **Kriterien bearbeiten**.

### Die Felder schützen

Setzen Sie unter **Einstellungen für die Vorlagensynchronisierung** neben jedem Feld, das auf den verknüpften Monitoren erhalten bleiben soll, ein Häkchen bei **Dieses Feld nicht synchronisieren**.

### Speichern

Speichern Sie Ihre Änderungen. Die Karte **Kriterien** und die Bestätigung beider Synchronisierungen unten listen die geschützten Felder auf.

### Synchronisieren

Verwenden Sie **Kriterien mit verknüpften Monitoren synchronisieren** oder **Aus Vorlage synchronisieren** an einem einzelnen verknüpften Monitor.
:::

Schützen Sie zum Beispiel auf einer API-Vorlage **Monitor-Ziel** und **Anfrage-Header**. Produktions- und Staging-Monitore behalten ihre eigenen URLs und Header, während beide die aktualisierten Kriterien der Vorlage und die übrigen ungeschützten Einstellungen erhalten.

Welche Optionen es gibt, hängt vom Monitortyp ab. Dazu gehören Ziele und Ports, HTTP-Anfrageoptionen, Datenbankverbindungen, DNS-Einstellungen, Infrastruktur-Selektoren und Telemetrie-Abfragen. Zusammengehörige Anmeldedaten, etwa ein Client-Zertifikat und sein privater Schlüssel, werden zusammen behalten.

### Wie Ausnahmen wirken

- Angehakte Felder behalten den aktuellen Wert jedes bestehenden Monitors, auch einen leeren oder nicht gesetzten Wert. Anfrage-Header und andere Sammlungen bleiben vollständig erhalten.
- Nicht angehakte Felder werden weiter aus der Vorlage synchronisiert. Entfernen Sie das Häkchen bei einem geschützten Feld und speichern Sie, damit bei der nächsten Synchronisierung sein Vorlagenwert kopiert wird.
- Ausnahmen gelten für Sammel- und Einzelsynchronisierungen. Sie werden in der Vorlage gespeichert und nicht für jede Synchronisierung einzeln ausgewählt.
- Neue Monitore beginnen weiterhin mit den Feldwerten der Vorlage. Ausnahmen wirken sich nur auf das Synchronisieren bestehender Monitore aus.
- Kriterien werden immer synchronisiert. Eine reine Kriteriensynchronisierung lässt das Überwachungsintervall, die Beschriftungen und andere Einstellungen auf Monitorebene unverändert.
- Bestehende Vorlagen haben keine Feldausnahmen, bis Sie welche einrichten. Netzwerkgerät-Monitore behalten ihre eigene Gerätebindung weiterhin automatisch, und die Ping-, IP-, Port- und NTP-Monitore, die ein Import aus der Netzwerkerkennung für Geräte angelegt hat, prüfen weiter die eigene Adresse jedes Geräts. Die Website-, API- und SSL-Zertifikat-Monitore eines solchen Imports behalten die Adresse jedes Geräts als Host ihrer URL und übernehmen Schema, Port und Pfad der Vorlage.

Bei Vorlagen mit mehreren Schritten wird das, was jeder Monitor behält, über die Schritt-IDs zugeordnet. Unabhängig erstellte einstufige Monitore können auch eine einstufige Vorlage erhalten. Ein Monitor, dessen Schritte sich nicht zuordnen lassen, bleibt, wie er ist, und die Synchronisierung nennt ihn, sodass ein neuer oder umsortierter Schritt nicht versehentlich das Ziel oder die Anmeldedaten eines anderen Schritts kopieren kann.

> [!IMPORTANT]
> Bevor Sie den Monitortyp einer gespeicherten Vorlage ändern (mit **Monitor-Standardwerte bearbeiten**), entfernen Sie unter **Kriterien bearbeiten** die Ausnahmen, die für den neuen Typ nicht gelten. Alle Ausnahmen einer Vorlage müssen für ihren Monitortyp existieren.

## API-Konfiguration

Jeder Schritt einer Vorlage akzeptiert ein Array `doNotSyncFields` in seinem Objekt `MonitorStep.value`. Für einen API-Monitor schützen Sie sein Ziel und die gesamte Header-Sammlung so:

```json title="monitorSteps (excerpt)"
{
  "_type": "MonitorSteps",
  "value": {
    "monitorStepsInstanceArray": [
      {
        "_type": "MonitorStep",
        "value": {
          "id": "<step id>",
          "doNotSyncFields": ["monitorDestination", "requestHeaders"]
        }
      }
    ]
  }
}
```

Lassen Sie das Array weg oder setzen Sie es auf `[]`, um jede unterstützte Schritteinstellung zu synchronisieren. Nicht unterstützte Feldnamen und Felder, die für den Monitortyp der Vorlage nicht gelten, werden abgelehnt. Das Array der Vorlage steuert die Synchronisierung; solche Metadaten an einem verknüpften Monitor überschreiben es nicht.

Eine Synchronisierung über die API (`POST /api/monitor-template/<template id>/sync-to-linked-monitors`, oder `/sync-to-monitor/<monitor id>` für einen Monitor) ersetzt auch, was die Monitore überwachen, sofern ihr Body nicht `"keepOwnTargets": true` enthält. Sie wird abgelehnt, bevor ein Monitor aktualisiert wird, wenn sich die Schritte eines Monitors nicht zuordnen lassen.

:::details Feldnamen für doNotSyncFields, nach Monitortyp
| Monitortyp | Feldnamen |
| --- | --- |
| Website, API, Ping, IP, Port, SSL-Zertifikat, NTP | `monitorDestination`, `requestTimeoutInMs`, `retryCount` |
| Nur API | `requestHeaders`, `requestType`, `requestBody` |
| Website und API | `doNotFollowRedirects`, `allowSelfSignedCertificates`, `tlsClientAuthentication` (Client-Zertifikat, Schlüssel und Passphrase zusammen) |
| Port, NTP | `monitorDestinationPort` (der Port eines Port-Monitors und seine LDAP-Prüfung zusammen) |
| Synthetischer Monitor, Benutzerdefinierter JavaScript-Code | `customCode` |
| Synthetischer Monitor | `browserTypes`, `screenSizeTypes`, `retryCountOnError` |
| DNS | `dnsMonitor.queryName`, `dnsMonitor.recordType`, `dnsMonitor.resolver` (DNS-Server und Port zusammen), `dnsMonitor.timeout`, `dnsMonitor.retries` |
| Domäne | `domainMonitor.domainName`, `domainMonitor.lookupMethod`, `domainMonitor.timeout`, `domainMonitor.retries` |
| DNSSEC | `dnssecMonitor.domainName`, `dnssecMonitor.resolvers`, `dnssecMonitor.checkNameserverConsistency`, `dnssecMonitor.signatureExpiryWarningDays`, `dnssecMonitor.timeout`, `dnssecMonitor.retries` |
| SQL-Abfrage | `sqlMonitor.connection`, `sqlMonitor.connectionTimeoutInMs`, `sqlMonitor.statementTimeoutInMs`, `sqlMonitor.query`, `sqlMonitor.maxRows` |
| Datenbank-Integrität | `databaseMonitor.connection`, `databaseMonitor.connectionTimeoutInMs`, `databaseMonitor.statementTimeoutInMs`, `databaseMonitor.enabledMetricGroups` |
| Externe Statusseite | `externalStatusPageMonitor.statusPageUrl`, `externalStatusPageMonitor.provider`, `externalStatusPageMonitor.components`, `externalStatusPageMonitor.timeout`, `externalStatusPageMonitor.retries` |
| Protokolle, Sicherheitsereignisse, Traces, KI / LLM, Metriken, Ausnahmen, Profile | `logMonitor`, `securityEventsMonitor`, `traceMonitor`, `llmMonitor`, `metricMonitor`, `exceptionMonitor`, `profileMonitor` (die gesamte Konfiguration des Monitors) |
| Sondenstatus | `probeStatusMonitor.probeIds` |

Infrastruktur-Monitore (Kubernetes, Docker-Container, Host, Podman-Container, Proxmox, OpenStack, VMware, XCP-ng, Docker Swarm, Ceph, Speicher-Array, IoT-Gerät) bieten ihren Ressourcen-Selektor, Filter (alle außer Host), Metrikabfragen und das Abfragezeitfenster an. Ihre Namen stehen unter **Einstellungen für die Vorlagensynchronisierung** in einer Vorlage dieses Typs.
:::

## Fehlerbehebung

:::details Ein verknüpfter Monitor tut nicht, was seine Vorlage sagt, etwa einen Vorfall eröffnen
Der Monitor hat noch die Kriterien von vor der Änderung der Vorlage. Seine Seite **Kriterien** sagt es: Klicken Sie dort auf **Aus Vorlage synchronisieren**, oder synchronisieren Sie alle verknüpften Monitore auf der Seite der Vorlage.
:::

:::details Eine Synchronisierung hat Monitore ausgelassen
Der Dialog nennt jeden von ihnen und den Grund, meist weil Ihre Berechtigungen ihn nicht abdecken. Bitten Sie jemanden, der jeden verknüpften Monitor aktualisieren darf, die Synchronisierung erneut auszuführen: Was bereits aktuell ist, bleibt, wie es ist.
:::

:::details Eine Synchronisierung lässt einen Monitor aus mit „a template step cannot be matched to an existing monitor step“
Der Monitor behält etwas Eigenes, und zu welchem seiner Schritte es gehört, ließ sich nicht feststellen, deshalb blieb er, wie er ist. Geben Sie den Schritten der Vorlage dieselben IDs wie den Schritten des Monitors, oder verwenden Sie eine einstufige Vorlage mit einstufigen Monitoren.
:::

:::details Die Synchronisierungsschaltflächen sind ausgegraut
Noch ist kein Monitor mit der Vorlage verknüpft. Erstellen Sie einen Monitor aus ihr oder klicken Sie unter **Verknüpfte Monitore** auf **Bestehende Monitore verknüpfen**.
:::

:::details Ein Verschieben lässt einen Monitor aus: „Das Gerät, für das dieser Monitor erstellt wurde, hat bereits einen mit dieser Vorlage verknüpften Monitor“
Das Gerät hat bereits einen aus der Zielvorlage für es erstellten Monitor, meist weil eine Regel für den automatischen Import vor dem Verschieben auf diese Vorlage ausgerichtet wurde. Löschen Sie den, den Sie nicht brauchen – der neuere hat den kürzesten Verlauf –, und verschieben Sie dann erneut.
:::

:::details Nachdem eine Regel für den automatischen Import auf eine neue Vorlage umgestellt wurde, haben Geräte zwei Monitore
Die Regel wurde mit **Ohne Verschieben speichern** gespeichert oder auf die Vorlage ausgerichtet, bevor ihr Formular das Verschieben anbot, und hat jedem Gerät neben seinem bisherigen Monitor den Monitor der neuen Vorlage gegeben. Löschen Sie die neuen Monitore und verschieben Sie dann die alten zur neuen Vorlage: Sie behalten ihren Verlauf, und die Regel erstellt keinen erneut.
:::

:::details Speichern schlägt fehl mit „Unsupported do not sync field“
Ein Name in `doNotSyncFields` ist kein Feld des Monitortyps der Vorlage. Prüfen Sie ihn anhand der Feldnamen oben.
:::

## Nächste Schritte

:::cards
- [Einen Monitor erstellen](/docs/monitor/create-monitor): Das Formular, das eine Vorlage ausfüllt.
- [API-Überwachung](/docs/monitor/api-monitor): Die Einstellungen, die eine API-Vorlage mitbringt.
- [Überwachungs-Geheimnisse](/docs/monitor/monitor-secrets): Anmeldedaten zwischen Monitoren teilen, ohne sie zu kopieren.
- [Terraform-Monitor-Schritte](/docs/terraform/monitor-steps): Monitore und ihre Schritte als Code verwalten.
:::
