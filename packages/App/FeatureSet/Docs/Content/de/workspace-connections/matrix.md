# Matrix

Verbinden Sie OneUptime mit jedem Matrix-Homeserver (Synapse, Dendrite, Conduit) sowie souveränen Matrix-Umgebungen wie Element, Tchap und BwMessenger. Senden Sie Vorfälle, Warnungen, Episoden, geplante Wartungen, Monitore, SLOs und Bereitschafts-Updates in Matrix-Räume, erstellen Sie automatisch private Vorfallsräume, laden Sie Einsatzkräfte ein und steuern Sie Vorfälle direkt aus Matrix per Bot-Befehl oder Reaktion.

:::cards
- [Matrix verbinden](#matrix-verbinden): Erstellen Sie ein Bot-Konto auf Ihrem Homeserver und verbinden Sie das Projekt.
- [Eigenes Konto verbinden](#eigenes-matrix-konto-verbinden): Verknüpfen Sie Ihre Matrix-Benutzer-ID, um Bot-Befehle in Ihrem eigenen Namen auszuführen.
- [Benachrichtigungsregeln](#benachrichtigungsregeln): In bestehende Räume posten oder pro Vorfall einen eigenen Raum erstellen.
- [Bot-Befehle und Appservice](#bot-befehle-und-appservice): Synapse oder Dendrite für `!ack`, `!resolve`, `!note` und Emoji-Reaktionen einrichten.
- [Netzwerk, interne CA und E2EE](#netzwerk-interne-ca-und-e2ee): Netzwerk bei Selbsthosting, Vertrauen in eine eigene CA und Hinweise zur Raumverschlüsselung.
:::

## So funktioniert es

```mermaid title="Von einem Ereignis in OneUptime zu einem Matrix-Raum"
flowchart TB
    event["Ein Vorfall, eine Warnung oder ein Ereignis<br/>entsteht oder ändert sich"] --> rules{"Benachrichtigungsregeln,<br/>deren Bedingungen passen"}
    rules -->|"Einen Raum<br/>für jedes erstellen"| own["Ein privater Vorfallsraum<br/>mit eingeladenen Einsatzkräften"]
    rules -->|"In bestehenden Räumen posten"| existing["Ihre bestehenden Matrix-Räume"]
    own --> message["Formatierte Nachricht über<br/>/_matrix/client/v3"]
    existing --> message
    message -->|"Eine Einsatzkraft antwortet mit !ack,<br/>!resolve, !note oder reagiert"| change["Appservice überträgt das Ereignis<br/>als diese Person an OneUptime"]
```

Zwei Verbindungen machen das Zusammenspiel möglich:

- **Die Projektverbindung**, einmal eingerichtet: ein dedizierter Matrix-Bot-Benutzer (z. B. `@oneuptime-bot:matrix.internal.gov`), dessen Zugriffstoken verschlüsselt auf dem OneUptime-Server gespeichert wird. Er postet Nachrichten, erstellt Vorfallsräume und lädt Einsatzkräfte über die Standard-Client-Server-API von Matrix (`/_matrix/client/v3`) ein.
- **Die eigene Verbindung jeder Person**: Jede Einsatzkraft verknüpft ihre Matrix-Benutzer-ID (`@alice:matrix.internal.gov`) über einen einmal nutzbaren Bestätigungslink per Direktnachricht. Eingehende Befehle und Reaktionen laufen in OneUptime mit den eigenen Projektberechtigungen dieser Einsatzkraft.

## Bevor Sie beginnen

- **Eine Rolle, die das Projekt verbinden darf:** **Projektinhaber**, **Projektadministrator** oder **Projektmitglied**. Zum Trennen braucht es **Projektinhaber** oder **Projektadministrator**.
- **Ein Matrix-Homeserver** (Synapse, Dendrite, Conduit oder ein verwalteter Element-, Tchap- oder BwMessenger-Server), auf dem Sie ein dediziertes Bot-Konto anlegen und sein Zugriffstoken erhalten können.
- **Unverschlüsselte Vorfallsräume** (empfohlen für Vorfallsräume, die ein Bot betreibt) oder ein lokaler Verschlüsselungs-Proxy wie Pantalaimon, falls die Richtlinie Ihres Homeservers E2EE in jedem Raum vorschreibt.

OneUptime spricht direkt mit Ihrem Matrix-Homeserver, ohne externe Cloud-Relays und ohne Abhängigkeiten von Drittanbietern.

## Matrix verbinden

:::steps
### Dediziertes Bot-Konto auf dem Homeserver anlegen

Registrieren Sie einen dedizierten Bot-Benutzer auf Ihrem Matrix-Homeserver (z. B. `@oneuptime-bot:matrix.internal.gov`) und stellen Sie dafür ein langlebiges Zugriffstoken aus. Verwenden Sie dafür nicht das persönliche Konto eines Menschen.

### Bot in bestehende Räume einladen

Laden Sie den Bot-Benutzer in jeden bestehenden Matrix-Raum ein, in den OneUptime posten soll. In den Räumen, die OneUptime für einen Vorfall oder eine Warnung automatisch erstellt, ist der Bot bereits der Ersteller und bleibt im Raum.

### In OneUptime testen und verbinden

Öffnen Sie **Projekteinstellungen** > **Arbeitsbereich** > **Matrix**. Klicken Sie auf **Verbindung testen**, um Ihre Homeserver-URL (z. B. `https://matrix.internal.gov`) und das Zugriffstoken des Bots gegen `/_matrix/client/v3/account/whoami` zu prüfen, ohne zu speichern. Klicken Sie anschließend auf **Matrix verbinden**, geben Sie die Homeserver-URL und das Zugriffstoken des Bots ein und klappen Sie bei Bedarf **Weitere Felder** auf, um Folgendes festzulegen:

- **Standard-Raumsichtbarkeit**: **Privat (nur auf Einladung)** (Standard) oder **Öffentlich** für automatisch erstellte Vorfallsräume.
- **Web-Client-URL**: Ihre Element-, Tchap- oder BwMessenger-Web-URL (z. B. `https://element.internal.gov`), damit die Schaltflächen **In Matrix öffnen** Räume in Ihrem eigenen Client statt in `matrix.to` öffnen.
- **Appservice-HS-Token**: das `hs_token` aus Ihrer Matrix-Appservice-Registrierung, wenn Sie eingehende Bot-Befehle und Emoji-Reaktionen nutzen möchten.

Solange kein Workspace verbunden ist, enthält der Abschnitt **Arbeitsbereich** der Menüs Vorfälle, Warnungen, Geplante Wartung, Monitore und Bereitschaft den Eintrag **Arbeitsbereich verbinden**, der ebenfalls hierher führt.

### Benachrichtigungsregel anlegen

Öffnen Sie **Vorfälle** > **Arbeitsbereich** > **Matrix** (oder Warnungen, Monitore, Bereitschaft, Geplante Wartung, Sicherheitsereignisse oder SLOs) und erstellen Sie eine Regel. Der Abschnitt **Arbeitsbereich** listet nur die Chat-Workspaces, die Ihr Projekt verbunden hat, daher erscheint **Matrix** dort, sobald es verbunden ist. Siehe [Benachrichtigungsregeln](#benachrichtigungsregeln).
:::

Das Bot-Zugriffstoken und das Appservice-`hs_token` werden ausschließlich verschlüsselt auf dem OneUptime-Server gespeichert und niemals an den Browser zurückgegeben.

## Eigenes Matrix-Konto verbinden

Um Bot-Befehle (`!ack`, `!resolve`, `!note`) in Ihrem eigenen Namen auszuführen und sich von OneUptime in automatisch erstellte Vorfallsräume einladen zu lassen, verknüpfen Sie Ihre Matrix-Benutzer-ID:

:::steps
### Bestätigungslink anfordern

Öffnen Sie **Benutzereinstellungen** > **Arbeitsbereich** > **Matrix**, klicken Sie auf **Ihr Matrix-Konto verbinden** und geben Sie Ihre vollständige Matrix-Benutzer-ID ein (z. B. `@alice:matrix.internal.gov`).

### Link aus Ihrer Matrix-Direktnachricht öffnen

OneUptime lädt Sie in einen Raum für Direktnachrichten ein und sendet Ihnen dort einen Bestätigungslink, jeden Link in einem neuen Raum. Öffnen Sie diesen Link innerhalb von 15 Minuten im selben Browser.
:::

Jeder Bestätigungslink ist einmalig nutzbar, an die Browser-Sitzung gebunden, die ihn angefordert hat, und läuft nach 15 Minuten ab. Niemand kann das Matrix-Konto einer anderen Person verknüpfen, ohne sowohl die OneUptime-Sitzung als auch das Matrix-Konto zu kontrollieren.

## Benachrichtigungsregeln

Matrix-Benachrichtigungsregeln funktionieren in allen sieben Produkten unter **Arbeitsbereich** > **Matrix**: **Vorfälle** (einschließlich Vorfallsepisoden und Zusammenfassungen), **Warnungen** (einschließlich Warnungsepisoden und Zusammenfassungen), **Geplante Wartung**, **Monitore**, **Bereitschaft**, **Sicherheitsereignisse** und **SLOs**. Alle Details zu Bedingungen und Regeln finden Sie unter [Benachrichtigungsregeln](/docs/workspace-connections/slack#benachrichtigungsregeln).

- **Bestehende Räume**: geben Sie Raumnamen, Raum-Aliase (`#ops:matrix.internal.gov`) oder kanonische Raum-IDs (`!roomid:matrix.internal.gov`) durch Kommas getrennt an.
- **Automatisch erstellte Vorfallsräume**: OneUptime erstellt pro Vorfall, Warnung, Episode oder Wartungsereignis einen Matrix-Raum mit der Standard-Raumsichtbarkeit des Projekts (standardmäßig privat, nur auf Einladung), lädt die Einsatzkräfte ein, die ihr Matrix-Konto verknüpft haben, und zeigt auf der Seite des Datensatzes eine Schaltfläche **In Matrix öffnen** sowie eine Mitgliederkarte **Matrix-Raum**.
- **Raumthemen**: Ein Raum, den OneUptime für einen Vorfall, eine Warnung, eine Episode oder ein Wartungsereignis erstellt, sagt in seinem Thema, wo der Datensatz steht, und ändert sich mit ihm, wie es das Thema eines Slack-Kanals tut: siehe [Kanalthemen](/docs/workspace-connections/slack#kanalthemen). Um das Thema den Menschen zu überlassen, deaktivieren Sie **Kanalthema aktuell halten** unter **Weitere Felder** im Schritt **Ziel** der Regel.
- **Lange Beschreibungen**: Die Nachricht, die einen Datensatz ankündigt, enthält seine ganze Beschreibung. Um lange Beschreibungen aus einem Raum herauszuhalten, wählen Sie in der Regel unter **Beschreibung in Nachrichten** entweder **Erste Zeilen** oder **Keine Beschreibung**: siehe [Beschreibungen in Nachrichten](/docs/workspace-connections/slack#beschreibungen-in-nachrichten).
- **Formatierte Nachrichten**: OneUptime postet jedes Update sowohl als reinen Text (`body`) als auch als bereinigtes `org.matrix.custom.html` (`formatted_body`) und entschärft `@room` in zitierten Titeln oder Beschreibungen von Vorfällen, sodass nicht vertrauenswürdiger Text nie einen ganzen Raum benachrichtigt.

## Bot-Befehle und Appservice

Damit Einsatzkräfte Vorfälle direkt aus Matrix-Räumen bestätigen, lösen oder kommentieren können, registrieren Sie OneUptime als Matrix Application Service (Appservice) in Synapse oder Dendrite.

### Unterstützte Befehle und Reaktionen

In jedem Matrix-Raum, den OneUptime für einen Vorfall, eine Warnung, eine Vorfallsepisode oder eine Warnungsepisode erstellt hat oder der damit verknüpft ist:

| Aktion in Matrix | Wirkung in OneUptime |
| --- | --- |
| `!ack` oder `!acknowledge` | Bestätigt den verknüpften Vorfall, die Warnung oder die Episode im Namen des Absenders. |
| `!resolve` | Löst den verknüpften Vorfall, die Warnung oder die Episode im Namen des Absenders. |
| `!note <message>` | Fügt eine private interne Notiz zum verknüpften Vorfall, zur Warnung oder zur Episode hinzu. |
| `!help` | Postet die Liste der unterstützten Befehle in den Raum. |
| Reaktion mit 👀 oder 👍 | Bestätigt den verknüpften Vorfall, die Warnung oder die Episode. |
| Reaktion mit ✅ | Löst den verknüpften Vorfall, die Warnung oder die Episode. |

### Synapse-Appservice-Registrierung

Erzeugen Sie ein zufälliges `as_token` und `hs_token`, speichern Sie die Registrierungsdatei auf Ihrem Synapse-Host und tragen Sie dasselbe `hs_token` unter **Weitere Felder** in **Projekteinstellungen** > **Arbeitsbereich** > **Matrix** ein:

```yaml title="oneuptime-appservice.yaml"
id: oneuptime-matrix
url: "https://<your-oneuptime-host>/api/matrix/appservice/<your-project-id>"
as_token: "<random-64-char-as-token>"
hs_token: "<random-64-char-hs-token>"
sender_localpart: oneuptime-bot
namespaces:
  users: []
  aliases: []
  rooms: []
```

Verweisen Sie in der `homeserver.yaml` von Synapse unter `app_service_config_files` auf diese Datei und laden Sie Synapse neu:

```yaml title="homeserver.yaml"
app_service_config_files:
  - /etc/matrix-synapse/oneuptime-appservice.yaml
```

> [!IMPORTANT]
> OneUptime prüft das Appservice-`hs_token` bei jeder Anfrage `PUT /_matrix/app/v1/transactions/:txnId` mit einem Vergleich in konstanter Zeit, dedupliziert Transaktions-IDs, ignoriert Ereignisse, die der Bot selbst gesendet hat, um Schleifen zu vermeiden, und setzt die OneUptime-Projektberechtigungen des verknüpften Absenders durch, bevor es einen Vorfall oder eine Warnung ändert.

## Netzwerk, interne CA und E2EE

- **Private Netze und Air-Gap-Umgebungen**: OneUptime verbindet sich per HTTPS direkt mit Ihrem Matrix-Homeserver. Setzen Sie bei selbst gehosteten Installationen, die RFC-1918- oder interne Homeserver ansprechen, `ALLOW_PRIVATE_NETWORK_WEBHOOKS=true` oder fügen Sie den Host Ihres Homeservers zu `PRIVATE_NETWORK_WEBHOOK_ALLOWLIST` hinzu.
- **Interne Enterprise-PKI / eigene CA**: Nutzt Ihr Matrix-Homeserver Zertifikate einer internen Zertifizierungsstelle, konfigurieren Sie `ssl.trustedCaBundle` in Helm oder `NODE_EXTRA_CA_CERTS` in Docker Compose. Der ausgehende Matrix-Client von OneUptime vertraut Ihrem konfigurierten CA-Bundle automatisch. Siehe [Air-Gapped Installation](/docs/installation/air-gapped).
- **Ende-zu-Ende-Verschlüsselung (E2EE)**: Die Standard-Client-Server-API von Matrix postet `m.room.message`-Ereignisse im Klartext. Deaktivieren Sie die Raumverschlüsselung der Vorfallsräume, die für OneUptime erstellt werden, damit der Bot ohne Verwaltung von Geräteschlüsseln direkt lesen und posten kann. Verlangt Ihre Sicherheitsrichtlinie E2EE in jedem Raum (etwa in strengen Tchap- oder BwMessenger-Bereichen), schalten Sie [Pantalaimon](https://github.com/matrix-org/pantalaimon) als E2EE-fähigen Reverse-Proxy zwischen OneUptime und Ihren Homeserver und richten Sie die **Homeserver-URL** von OneUptime auf Pantalaimon.

## Fehlerbehebung

| Symptom | Lösung |
| --- | --- |
| **Verbindung testen** schlägt mit `401` / `M_UNKNOWN_TOKEN` fehl | Erzeugen Sie auf Ihrem Homeserver ein neues Zugriffstoken für den Bot und verbinden Sie unter **Projekteinstellungen** > **Arbeitsbereich** > **Matrix** erneut. |
| Posts schlagen mit `403` / `M_FORBIDDEN` fehl | Laden Sie den Bot-Benutzer in den Ziel-Matrix-Raum ein oder prüfen Sie die Power-Levels des Raums, damit der Bot `m.room.message`-Ereignisse senden und Benutzer einladen darf. |
| TLS-Zertifikatsfehler am internen Homeserver | Hinterlegen Sie Ihr internes CA-Zertifikat in `ssl.trustedCaBundle` (Helm) oder `NODE_EXTRA_CA_CERTS` (Docker Compose) und starten Sie OneUptime neu. |
| Bot-Befehle (`!ack`, `!resolve`, `!note`) reagieren nicht | Prüfen Sie, ob Appservice-`url` und `hs_token` mit **Projekteinstellungen** > **Arbeitsbereich** > **Matrix** übereinstimmen, ob Synapse OneUptime per HTTPS erreicht und ob die Einsatzkraft ihre Matrix-Benutzer-ID unter **Benutzereinstellungen** > **Arbeitsbereich** > **Matrix** verknüpft hat. |
| Nachrichten lassen sich nicht entschlüsseln | Vorfallsräume, in die der Bot direkt postet, müssen unverschlüsselt sein, oder der Datenverkehr muss über einen E2EE-Dienst wie Pantalaimon laufen. |

## Nächste Schritte

:::cards
- [Slack](/docs/workspace-connections/slack): Vollständige Übersicht zu Bedingungen und Zusammenfassungen von Workspace-Regeln.
- [Mattermost](/docs/workspace-connections/mattermost): Referenz für selbst gehostete Chat-Integrationen.
- [Air-Gapped Installation](/docs/installation/air-gapped): OneUptime offline mit interner PKI und privaten Registries betreiben.
:::
