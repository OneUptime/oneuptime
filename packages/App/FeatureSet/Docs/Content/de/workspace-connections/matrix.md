# Matrix

Verbinden Sie OneUptime mit jedem Matrix-Homeserver (Synapse, Dendrite, Conduit) sowie souveränen Matrix-Umgebungen wie Element, Tchap und BwMessenger. Senden Sie Vorfälle, Warnungen, Episoden, geplante Wartungen, Monitore, SLOs und Bereitschafts-Updates in Matrix-Räume, erstellen Sie automatisch private Vorfallsräume, laden Sie Einsatzkräfte ein und steuern Sie Vorfälle direkt aus Matrix per Bot-Befehl oder Reaktion.

:::cards
- [Matrix verbinden](#matrix-verbinden): Erstellen Sie ein Bot-Konto auf Ihrem Homeserver und verbinden Sie das Projekt.
- [Eigenes Konto verbinden](#eigenes-matrix-konto-verbinden): Verknüpfen Sie Ihre Matrix-Benutzer-ID, um Befehle im eigenen Namen auszuführen.
- [Benachrichtigungsregeln](#benachrichtigungsregeln): In bestehende Räume posten oder pro Vorfall einen eigenen Raum erstellen.
- [Bot-Befehle und Appservice](#bot-befehle-und-appservice): Synapse oder Dendrite für `!ack`, `!resolve`, `!note` und Reaktionen einrichten.
- [Netzwerk, interne CA und E2EE](#netzwerk-interne-ca-und-e2ee): Self-Hosting-Netzwerk, eigene CA-Zertifikate und Raumverschlüsselung.
:::

## So funktioniert es

```mermaid title="Von einem Ereignis in OneUptime zu einer Matrix-Nachricht"
flowchart TB
    event["Vorfall, Alarm oder Ereignis<br/>wird erstellt oder geändert"] --> rules{"Passende<br/>Benachrichtigungsregeln"}
    rules -->|"Raum pro Ereignis<br/>erstellen"| own["Privater Vorfallsraum<br/>mit eingeladenem Team"]
    rules -->|"In bestehende<br/>Räume posten"| existing["Bestehende Matrix-Räume"]
    own --> message["Formatierte Nachricht über<br/>Client-Server-API v3"]
    existing --> message
    message -->|"Team sendet !ack, !resolve,<br/>!note oder reagiert"| change["Appservice überträgt Aktion<br/>als Benutzer an OneUptime"]
```

Zwei Verbindungen machen das Zusammenspiel möglich:

- **Die Projektverbindung**, einmalig eingerichtet: ein dedizierter Matrix-Bot (z. B. `@oneuptime-bot:matrix.internal.gov`), dessen Zugriffstoken verschlüsselt auf dem OneUptime-Server gespeichert wird. Er sendet Nachrichten, erstellt Vorfallsräume und lädt Einsatzkräfte über die Standard-API (`/_matrix/client/v3`) ein.
- **Die persönliche Verbindung**: jedes Teammitglied verknüpft seine Matrix-Benutzer-ID (`@alice:matrix.internal.gov`) über einen einmaligen Bestätigungslink per Direktnachricht. Eingehende Befehle und Reaktionen laufen mit den eigenen Projektberechtigungen.

## Bevor Sie beginnen

- **Erforderliche Rolle:** **Project Owner**, **Project Admin** oder **Project Member**. Zum Trennen ist **Project Owner** oder **Project Admin** nötig.
- **Ein Matrix-Homeserver** (Synapse, Dendrite, Conduit oder verwaltetes Element, Tchap bzw. BwMessenger), auf dem Sie ein dediziertes Bot-Konto samt Zugriffstoken anlegen können.
- **Unverschlüsselte Vorfallsräume** (empfohlen für Bot-gestützte Räume) oder ein lokaler Verschlüsselungs-Proxy wie Pantalaimon, falls alle Räume zwingend E2EE nutzen müssen.

OneUptime kommuniziert direkt mit Ihrem Matrix-Homeserver ohne externe Cloud-Relays oder Drittanbieterdienste.

## Matrix verbinden

:::steps
### Dediziertes Bot-Konto auf dem Homeserver anlegen

Registrieren Sie ein eigenes Bot-Konto auf Ihrem Matrix-Homeserver (z. B. `@oneuptime-bot:matrix.internal.gov`) und erstellen Sie ein langlebiges Zugriffstoken. Verwenden Sie kein persönliches Konto.

### Bot in bestehende Räume einladen

Laden Sie den Bot in jeden bestehenden Matrix-Raum ein, in den OneUptime posten soll. Bei automatisch erstellten Vorfallsräumen ist der Bot bereits Ersteller und bleibt im Raum.

### In OneUptime testen und verbinden

Öffnen Sie **Projekteinstellungen** > **Arbeitsbereich** > **Matrix**. Klicken Sie auf **Verbindung testen**, um Ihre Homeserver-URL (z. B. `https://matrix.internal.gov`) und das Bot-Token über `/_matrix/client/v3/account/whoami` ohne Speichern zu prüfen. Klicken Sie anschließend auf **Matrix verbinden**, geben Sie URL und Token ein und klappen Sie bei Bedarf **Weitere Felder** auf:

- **Standard-Raumsichtbarkeit**: **Privat (nur auf Einladung)** (Standard) oder **Öffentlich** für automatisch erstellte Vorfallsräume.
- **Web-Client-URL**: Ihre Element-, Tchap- oder BwMessenger-Web-URL (z. B. `https://element.internal.gov`), damit **In Matrix öffnen** direkt Ihren Client statt `matrix.to` öffnet.
- **Appservice-HS-Token**: das `hs_token` aus Ihrer Matrix-Appservice-Registrierung für eingehende Bot-Befehle und Emoji-Reaktionen.

Solange kein Workspace verbunden ist, enthält der Abschnitt **Arbeitsbereich** der Menüs Vorfälle, Warnungen, Geplante Wartung, Monitore und Bereitschaft den Eintrag **Arbeitsbereich verbinden**, der ebenfalls hierher führt.

### Benachrichtigungsregel anlegen

Öffnen Sie **Vorfälle** > **Arbeitsbereich** > **Matrix** (oder Warnungen, Monitore, Bereitschaft, Geplante Wartungen, Sicherheitsereignisse oder SLOs) und erstellen Sie eine Regel. Der Abschnitt **Arbeitsbereich** listet nur die Chat-Workspaces, die Ihr Projekt verbunden hat, daher erscheint **Matrix** dort, sobald es verbunden ist. Siehe [Benachrichtigungsregeln](#benachrichtigungsregeln).
:::

Das Bot-Zugriffstoken und das Appservice-`hs_token` werden ausschließlich verschlüsselt auf dem OneUptime-Server gespeichert und niemals an den Browser zurückgegeben.

## Eigenes Matrix-Konto verbinden

Um Bot-Befehle (`!ack`, `!resolve`, `!note`) im eigenen Namen auszuführen und automatisch in Vorfallsräume eingeladen zu werden, verknüpfen Sie Ihre Matrix-Benutzer-ID:

:::steps
### Bestätigungslink anfordern

Öffnen Sie **Benutzereinstellungen** > **Arbeitsbereich** > **Matrix**, klicken Sie auf **Ihr Matrix-Konto verbinden** und geben Sie Ihre vollständige Matrix-Benutzer-ID ein (z. B. `@alice:matrix.internal.gov`).

### Link aus Ihrer Matrix-Direktnachricht öffnen

OneUptime sendet Ihnen eine Direktnachricht mit einem Bestätigungslink. Öffnen Sie diesen Link innerhalb von 15 Minuten im selben Browser.
:::

Jeder Bestätigungslink ist einmalig nutzbar, an die aktuelle Browser-Sitzung gebunden und läuft nach 15 Minuten ab. Niemand kann ein fremdes Matrix-Konto ohne Zugriff auf beide Konten verknüpfen.

## Benachrichtigungsregeln

Matrix-Benachrichtigungsregeln funktionieren in allen sieben Produkten unter **Arbeitsbereich** > **Matrix**: **Vorfälle** (inkl. Episoden und Zusammenfassungen), **Alarme** (inkl. Episoden und Zusammenfassungen), **Geplante Wartungen**, **Monitore**, **Bereitschaft**, **Sicherheitsereignisse** und **SLOs**. Details zu Bedingungen und Filtern finden Sie unter [Benachrichtigungsregeln](/docs/workspace-connections/slack#benachrichtigungsregeln).

- **Bestehende Räume**: geben Sie Raumnamen, Raum-Aliase (`#ops:matrix.internal.gov`) oder Raum-IDs (`!roomid:matrix.internal.gov`) durch Kommas getrennt an.
- **Automatische Vorfallsräume**: OneUptime legt pro Vorfall, Warnung, Episode oder Wartungsereignis einen Raum mit der gewählten Standardsichtbarkeit an, lädt verknüpfte Einsatzkräfte ein und zeigt **In Matrix öffnen** sowie die **Matrix-Raum**-Mitgliederkarte auf der Detailseite.
- **Formatierte Nachrichten**: OneUptime sendet sowohl reinen Text (`body`) als auch bereinigtes `org.matrix.custom.html` (`formatted_body`) und entschärft `@room` in zitierten Titeln oder Beschreibungen.

## Bot-Befehle und Appservice

Damit Einsatzkräfte Vorfälle direkt aus Matrix-Räumen bestätigen, lösen oder kommentieren können, registrieren Sie OneUptime als Matrix Application Service (Appservice) in Synapse oder Dendrite.

### Unterstützte Befehle und Reaktionen

In jedem Matrix-Raum, der mit einem Vorfall, einer Warnung oder einer Episode verknüpft ist:

| Aktion in Matrix | Wirkung in OneUptime |
| --- | --- |
| `!ack` / `!acknowledge` | Bestätigt den verknüpften Vorfall, die Warnung oder die Episode im Namen des Absenders. |
| `!resolve` | Löst den verknüpften Vorfall, die Warnung oder die Episode im Namen des Absenders. |
| `!note <message>` | Fügt eine private interne Notiz zum verknüpften Vorfall, zur Warnung oder zur Episode hinzu. |
| `!help` | Sendet die Übersicht aller unterstützten Befehle in den Raum. |
| 👀 / 👍 | Bestätigt den verknüpften Vorfall, die Warnung oder die Episode. |
| ✅ | Löst den verknüpften Vorfall, die Warnung oder die Episode. |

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
> OneUptime prüft das Appservice-`hs_token` bei jeder `PUT /_matrix/app/v1/transactions/:txnId`-Anfrage in konstanter Zeit, dedupliziert Transaktions-IDs, ignoriert eigene Bot-Ereignisse zur Schleifenvermeidung und erzwingt die Projektberechtigungen des verknüpften Benutzers.

## Netzwerk, interne CA und E2EE

- **Private Netze und Air-Gap-Umgebungen**: OneUptime spricht direkt per HTTPS mit Ihrem Matrix-Homeserver. Setzen Sie für interne RFC-1918-Homeserver `ALLOW_PRIVATE_NETWORK_WEBHOOKS=true` oder ergänzen Sie den Host in `PRIVATE_NETWORK_WEBHOOK_ALLOWLIST`.
- **Interne Enterprise-PKI / eigene CA**: Nutzt Ihr Homeserver Zertifikate einer internen Zertifizierungsstelle, konfigurieren Sie `ssl.trustedCaBundle` in Helm oder `NODE_EXTRA_CA_CERTS` in Docker Compose. Siehe [Air-Gapped Installation](/docs/installation/air-gapped).
- **Ende-zu-Ende-Verschlüsselung (E2EE)**: Die Standard-Client-Server-API sendet unverschlüsselte `m.room.message`-Events. Deaktivieren Sie daher die Raumverschlüsselung für Bot-Vorfallsräume oder schalten Sie [Pantalaimon](https://github.com/matrix-org/pantalaimon) als E2EE-Proxy zwischen OneUptime und Ihrem Homeserver.

## Fehlerbehebung

| Symptom | Lösung |
| --- | --- |
| **Verbindung testen** schlägt mit `401` / `M_UNKNOWN_TOKEN` fehl | Erstellen Sie ein neues Zugriffstoken für den Bot und verbinden Sie das Projekt unter **Projekteinstellungen** > **Arbeitsbereich** > **Matrix** erneut. |
| Nachrichten schlagen mit `403` / `M_FORBIDDEN` fehl | Laden Sie den Bot in den Zielraum ein und prüfen Sie die Power-Levels, damit der Bot `m.room.message` senden und Benutzer einladen darf. |
| TLS-Zertifikatsfehler am internen Homeserver | Hinterlegen Sie Ihr internes CA-Zertifikat in `ssl.trustedCaBundle` (Helm) oder `NODE_EXTRA_CA_CERTS` (Docker Compose) und starten Sie OneUptime neu. |
| Bot-Befehle (`!ack`, `!resolve`, `!note`) reagieren nicht | Prüfen Sie, ob Appservice-`url` und `hs_token` übereinstimmen, Synapse OneUptime per HTTPS erreicht und die Einsatzkraft ihr Matrix-Konto unter **Benutzereinstellungen** > **Arbeitsbereich** > **Matrix** verbunden hat. |
| Nachrichten sind nicht entschlüsselbar | Vorfallsräume müssen ohne E2EE betrieben werden oder der Datenverkehr muss über einen E2EE-Proxy wie Pantalaimon laufen. |

## Nächste Schritte

:::cards
- [Slack](/docs/workspace-connections/slack): Vollständige Übersicht zu Bedingungen und Zusammenfassungen von Workspace-Regeln.
- [Mattermost](/docs/workspace-connections/mattermost): Referenz für selbst gehostete Chat-Integrationen.
- [Air-Gapped Installation](/docs/installation/air-gapped): OneUptime offline mit interner PKI und privaten Registries betreiben.
:::
