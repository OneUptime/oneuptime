# MCP-Server

Mit dem OneUptime MCP-Server kann ein KI-Assistent direkt mit Ihrem OneUptime-Projekt arbeiten. Verbinden Sie Claude, Cursor, VS Code mit GitHub Copilot oder einen anderen Client des Model Context Protocol (MCP), und bitten Sie ihn, einen Vorfall zu untersuchen, Logs und Traces abzufragen, eine Warnung zu bestätigen oder einen Monitor einzurichten: Er ruft die Tools von OneUptime mit Ihren Berechtigungen auf, oder mit denen eines API-Schlüssels.

:::cards
- [Einen Client verbinden](#einen-client-verbinden): Geben Sie Ihrem Client die Adresse des Servers, und melden Sie sich an.
- [Anmelden mit OneUptime](#anmelden-mit-oneuptime): Was ein verbundener Client tun darf und wie Sie ihn trennen.
- [Ihren API-Schlüssel erhalten](#ihren-api-schlüssel-erhalten): Für einen Agenten, der unbeaufsichtigt läuft.
- [Fehlerbehebung](#fehlerbehebung): Probleme mit Anmeldung, Berechtigungen und Verbindung.
:::

Diese Seite handelt von KI-Assistenten, die sich mit OneUptime verbinden. Damit stattdessen OneUptime AI die Werkzeuge anderer MCP-Server nutzt, etwa die von AWS oder GitHub, siehe [Externe MCP-Server](/docs/ai/external-mcp-servers).

## So funktioniert es

Der MCP-Server ist Teil jeder OneUptime-Instanz, unter `/mcp` auf derselben Adresse wie das Dashboard, und spricht den Streamable-HTTP-Transport. Es gibt nichts zu installieren.

- **OneUptime Cloud**: `https://oneuptime.com/mcp`
- **Selbst gehostet**: `https://your-oneuptime-domain.com/mcp`

```mermaid title="Wie ein Client Ihr Projekt erreicht"
flowchart TB
    C["Ihr MCP-Client:<br/>Claude, Cursor,<br/>VS Code"] -->|"HTTP an /mcp"| M["Der MCP-Server<br/>von OneUptime"]
    M --> W{"Wie weist sich<br/>der Client aus?"}
    W -->|"er hat sich<br/>angemeldet"| P["Als Sie, im<br/>gewählten<br/>Projekt"]
    W -->|"ein API-<br/>Schlüssel"| K["Als der<br/>Schlüssel,<br/>in seinem<br/>Projekt"]
    W -->|"keins von<br/>beiden"| U["Nur Tools für<br/>öffentliche<br/>Statusseiten"]
    P --> A["Die API von<br/>OneUptime,<br/>mit genau diesen<br/>Berechtigungen"]
    K --> A
```

Der Server ist zustandslos: Er vergibt keine Sitzungs-IDs, und jede Anfrage steht für sich, sodass er hinter Load Balancern und mit mehreren Replikaten funktioniert.

## Was die Tools abdecken

- **Monitore**: Monitore anlegen und konfigurieren, ihren Status prüfen und ihren Verlauf ansehen.
- **Vorfallreaktion**: Vorfälle anlegen, bestätigen und lösen, interne oder öffentliche Notizen hinzufügen und sie bis zur Lösung verfolgen.
- **Warnungen**: Warnungen bestätigen und lösen, Notizen hinzufügen und Warnungszustände und -schweregrade verwalten.
- **Teams und Bereitschaft**: Teams und Bereitschaftsrichtlinien verwalten.
- **Statusseiten**: Statusseiten verwalten und Ankündigungen veröffentlichen.
- **Geplante Wartung**: Wartungsereignisse anlegen und verwalten.
- **Telemetrie**: Logs, Metriken, Traces, Ausnahmen, Monitor-Logs, Sicherheitsereignisse und mehr abfragen, nur lesend.

Es gibt Tools zum Anlegen, Abrufen, Auflisten, Aktualisieren, Löschen und Zählen für 68 Arten von Datensätzen, Tools zum Auflisten und Zählen für 9 Arten von Telemetrie und Tools speziell für die Vorfallreaktion. Eine Art von Datensatz ohne ein Feld, das Sie nach dem Anlegen ändern können, etwa die Verknüpfung eines Vorfalls mit einer Warnung, hat kein Tool zum Aktualisieren. Nur lesende Tools tragen `readOnlyHint` und jedes Tool, das etwas ändert, trägt `destructiveHint`, sodass ein Client nur lesende Aufrufe selbstständig ausführen und Sie vor jeder Änderung fragen kann. `openWorldHint` kennzeichnet die Tools, die über Ihr Projekt hinausreichen: die Tools für öffentliche Statusseiten; die Änderungen, die auf einer Statusseite angezeigt und an ihre Abonnenten gesendet werden, etwa ein neuer Vorfall, eine Änderung seines Zustands oder eine öffentliche Notiz; Einladungen, die per E-Mail an Personen gehen, die noch nicht zu Ihrem Projekt gehören müssen; und die Tools, die einen Monitor, einen Datenspeicher oder ein BI-Tool anlegen oder ändern, da OneUptime danach die Adresse erreicht, die Sie angeben. Ein fehlgeschlagener Tool-Aufruf kommt als Tool-Ergebnis zurück (`isError: true`) mit einem `statusCode`, den Details und einem Vorschlag, nicht als MCP-Protokollfehler, sodass der Agent den Fehler lesen und sich selbst korrigieren kann. Standardmäßig gibt `tools/list` das kuratierte `core`-Toolset (bis zu 60 Tools) zurück, damit IDE-Clients innerhalb ihrer Tool-Limits bleiben; hängen Sie `?toolsets=core,incidents,monitors,telemetry` oder `?toolsets=all` an, um die angezeigten Tool-Gruppen auszuwählen. Datums- und Farbfelder akzeptieren einfache ISO-8601-Zeichenketten (`"2026-07-04T00:00:00Z"`) und Hex-Farben (`"#ff0000"`) ebenso wie typisierte Objekte.

## Bevor Sie beginnen

- Eine OneUptime-Instanz: OneUptime Cloud oder selbst gehostet.
- Ein MCP-Client, etwa Claude Code, Claude, VS Code mit GitHub Copilot oder Cursor.
- Ein OneUptime-Konto zum Anmelden oder ein OneUptime-API-Schlüssel für einen Agenten, der unbeaufsichtigt läuft. Die Tools für öffentliche Statusseiten brauchen keins von beiden.
- In OneUptime Cloud der Growth-Tarif oder höher: Das Verbinden eines MCP-Clients ist in denselben Tarifen verfügbar wie API-Schlüssel.

## Einen Client verbinden

Geben Sie dem Client die Adresse des Servers und sonst nichts. Wenn er zum ersten Mal Ihre Daten braucht, öffnet er OneUptime in Ihrem Browser, damit Sie sich anmelden (siehe [Anmelden mit OneUptime](#anmelden-mit-oneuptime)). Verwenden Sie auf einer selbst gehosteten Instanz `https://your-oneuptime-domain.com/mcp` statt `https://oneuptime.com/mcp`.

:::tabs
@tab Claude Code
```bash
claude mcp add --transport http oneuptime https://oneuptime.com/mcp
```
Führen Sie dann in Claude Code `/mcp` aus und wählen Sie **oneuptime**, um sich anzumelden.
@tab Claude
Öffnen Sie in Claude **Customize → Connectors**, wählen Sie **Add custom connector** und geben Sie `https://oneuptime.com/mcp` ein. Claude fordert Sie auf, sich bei OneUptime anzumelden, wenn es zum ersten Mal Ihre Daten braucht.
@tab VS Code
Fügen Sie dies Ihrer MCP-Konfiguration hinzu (wo sie liegt, steht unter [VS Code mit GitHub Copilot](#vs-code-mit-github-copilot)). VS Code öffnet OneUptime zum Anmelden, wenn Sie den Server starten:
```json
{
  "servers": {
    "oneuptime": {
      "type": "http",
      "url": "https://oneuptime.com/mcp"
    }
  }
}
```
@tab Cursor
```json
{
  "mcpServers": {
    "oneuptime": {
      "url": "https://oneuptime.com/mcp"
    }
  }
}
```
@tab ChatGPT
Öffnen Sie in ChatGPT Einstellungen > Apps & Konnektoren, wählen Sie Erstellen und geben Sie `https://oneuptime.com/mcp` ein. ChatGPT bittet Sie, sich bei OneUptime anzumelden, sobald es Ihre Daten zum ersten Mal braucht.
@tab Codex CLI
```bash
codex mcp add oneuptime --url https://oneuptime.com/mcp
```
Führen Sie dann `codex mcp login oneuptime` aus, um sich anzumelden.
@tab Windsurf
```json
{
  "mcpServers": {
    "oneuptime": {
      "serverUrl": "https://oneuptime.com/mcp"
    }
  }
}
```
:::

Jeder andere Client, der MCP-Autorisierung unterstützt, funktioniert genauso: Geben Sie ihm die Adresse, und er findet alles Weitere selbst. Das Protokoll steht unter [Anmelden (OAuth 2.1)](#anmelden-oauth-21).

Das Dashboard enthält diese Schritte ebenfalls, mit der Adresse Ihrer Instanz bereits eingesetzt: **Projekteinstellungen → KI → MCP-Server**. Und von jeder Ressource aus (einem Monitor, einem Vorfall, einer Statusseite und so weiter) klappen Sie **Entwickler** in ihrem Seitenmenü auf und wählen **KI-Assistenten**: Diese Seite schlägt auch Prompts vor, die die Ressource und ihre ID nennen, damit der Assistent sie sofort findet. Für eine Ressource, für die der MCP-Server noch keine Tools hat, etwa eine Monitor-Gruppe, zeigt die Seite, wie ein Assistent, der Befehle ausführen kann, stattdessen über die REST-API damit arbeiten kann.

## Anmelden mit OneUptime

Am einfachsten verbinden Sie sich, indem Sie Ihrem MCP-Client die Adresse des Servers geben und sonst nichts. Wenn der Client zum ersten Mal Ihre Daten braucht, öffnet er eine OneUptime-Seite in Ihrem Browser:

:::steps
1. Melden Sie sich bei OneUptime an, falls Sie noch nicht angemeldet sind.
2. Wählen Sie das Projekt, in dem der Client arbeiten soll.
3. Wählen Sie **Lesen und Schreiben** oder **Nur Lesen**.
4. Klicken Sie auf **Autorisieren**.
:::

Der Client handelt dann in diesem Projekt als Sie. Es gibt keinen API-Schlüssel, den Sie anlegen, kopieren oder rotieren müssten, und nichts Geheimes wird in einer Konfigurationsdatei gespeichert.

Was ein verbundener Client tun kann:

- **Er hat Ihre Berechtigungen, und nie mehr.** Was Ihre Teams Ihnen im Projekt erlauben, kann auch der Client. Ändert sich Ihre Rolle oder verlassen Sie das Projekt, gilt das ab der nächsten Anfrage des Clients. Wenn Sie das Projekt verlassen, wird der Client außerdem getrennt: Seine Autorisierung wird gelöscht, und wenn Sie wieder beitreten, verbinden Sie ihn erneut.
- **Nur Lesen heißt nur lesen.** Ein Client, der nur lesend autorisiert ist, kann die Tools `get_`, `list_` und `count_` verwenden. Tools, die anlegen, aktualisieren, löschen, bestätigen oder lösen, werden abgelehnt, vom MCP-Server und von der OneUptime-API dahinter. Sie können einem Client nie mehr Zugriff geben, als er angefordert hat.
- **Er gilt für ein Projekt.** Um ein zweites Projekt zu nutzen, verbinden Sie den Client erneut und wählen dieses Projekt.
- **Er funktioniert nur über den MCP-Server.** Das Zugriffstoken des Clients wird vom MCP-Endpunkt akzeptiert und nirgends sonst. Es kann nicht verwendet werden, um die REST-API von OneUptime direkt aufzurufen.
- **Instanzadministratoren werden nicht anders behandelt.** Ein Client, den ein Master-Admin verbunden hat, hat das, was die Teams dieser Person im Projekt gewähren, keinen instanzweiten Zugriff.

### Verbundene Clients verwalten

Jeder Client, der durch Anmelden verbunden wurde, ist unter **Projekteinstellungen → KI → MCP-Server** unter **Verbundene MCP-Clients** aufgeführt, mit der Person, die ihn verbunden hat, dem, was er tun darf, und dem Zeitpunkt seiner letzten Nutzung. Sie sehen die Clients, die Sie verbunden haben; Projektinhaber und Projektadministratoren sehen die aller.

Klicken Sie auf **Trennen**, um einen Client abzumelden. Er funktioniert sofort nicht mehr.

Ein Client bleibt verbunden, solange er genutzt wird. Einer, der 30 Tage lang nicht genutzt wurde, muss sich erneut anmelden.

### Steuern, wer Clients verbinden darf

Standardmäßig kann jedes Projektmitglied einen MCP-Client verbinden. Um die Mitglieder eines Teams daran zu hindern, öffnen Sie die Seite **Berechtigungen** des Teams, öffnen unten **Weitere Einstellungen** und fügen unter **Berechtigungen blockieren** die Berechtigung **Authorize MCP Client** hinzu. Clients, die diese Mitglieder bereits verbunden haben, funktionieren sofort nicht mehr.

Wenn das Projekt Single Sign-On verlangt, melden Sie sich in Ihrem Browser per SSO beim Projekt an, bevor Sie einen Client autorisieren. Die Verbindung des Clients hält so lange wie diese SSO-Anmeldung; wenn sie abläuft oder der SSO-Anbieter, mit dem Sie sich angemeldet haben, ausgeschaltet oder gelöscht wird, verbinden Sie den Client erneut.

In OneUptime Cloud ist das Verbinden eines MCP-Clients in denselben Tarifen verfügbar wie API-Schlüssel (Growth und höher).

In der Enterprise Edition wird jede Änderung, die ein verbundener Client vornimmt, im Audit-Log unter der Person erfasst, die ihn verbunden hat, mit dem Namen des Clients. Änderungen mit einem API-Schlüssel zeigen den Namen des Schlüssels.

## Ihren API-Schlüssel erhalten

Verwenden Sie einen API-Schlüssel für einen Agenten, der unbeaufsichtigt läuft, etwa einen geplanten Job oder eine CI-Pipeline, bei denen niemand da ist, um sich anzumelden.

:::steps
### Den Schlüssel anlegen

Gehen Sie zu **Projekteinstellungen → Erweitert → API-Schlüssel** und klicken Sie auf **API-Schlüssel erstellen**. Geben Sie ihm einen Namen, etwa "MCP Server".

### Festlegen, was er darf

Wählen Sie unter **Zugriff** **Betrachter** für einen Agenten, der nur liest, oder **Projektadministrator** für einen, der auch anlegt, aktualisiert und löscht (siehe [Berechtigungen von API-Schlüsseln](#berechtigungen-von-api-schlüsseln)).

### Den Schlüssel kopieren

Klicken Sie auf **API-Schlüssel erstellen**. OneUptime zeigt den Schlüssel einmal an, im Dialog **Kopieren Sie Ihren API-Schlüssel**: Kopieren Sie ihn, bevor Sie auf **Fertig** klicken.
:::

API-Schlüssel gehören zu einem Projekt: Der MCP-Server entnimmt das Projekt dem Schlüssel, sodass Tools zum Anlegen nie ein Argument `projectId` brauchen.

> [!WARNING]
> Geben Sie einem KI-Agenten nie einen Master-Schlüssel. Ein OneUptime-Master-API-Schlüssel wird ebenfalls in diesem Header akzeptiert und gewährt Admin-Zugriff auf die gesamte Instanz. Verwenden Sie immer einen Projekt-API-Schlüssel mit dem Minimum, das der Agent braucht: Ein nur lesender Schlüssel reicht für jedes Tool `get_`, `list_` und `count_`.

## Mit einem API-Schlüssel verbinden

Senden Sie den Schlüssel im Header `x-api-key`. Eine Anfrage, die einen API-Schlüssel trägt, wird nie zur Anmeldung aufgefordert. Verwenden Sie auf einer selbst gehosteten Instanz Ihre eigene Domain statt `oneuptime.com`.

:::tabs
@tab Claude Code
```bash
claude mcp add --transport http oneuptime https://oneuptime.com/mcp --header "x-api-key: your-api-key-here"
```
@tab Claude Desktop
Fügen Sie dies zu `claude_desktop_config.json` hinzu, unter macOS in `~/Library/Application Support/Claude/`, unter Windows in `%APPDATA%\Claude\` oder unter Linux in `~/.config/Claude/`:
```json
{
  "mcpServers": {
    "oneuptime": {
      "transport": "streamable-http",
      "url": "https://oneuptime.com/mcp",
      "headers": {
        "x-api-key": "your-api-key-here"
      }
    }
  }
}
```
@tab VS Code
Die Eingabevariable mit `"password": true` fragt beim Start des Servers nach dem Schlüssel, statt ihn im Klartext zu speichern:
```json
{
  "servers": {
    "oneuptime": {
      "type": "http",
      "url": "https://oneuptime.com/mcp",
      "headers": {
        "x-api-key": "${input:oneuptime-api-key}"
      }
    }
  },
  "inputs": [
    {
      "type": "promptString",
      "id": "oneuptime-api-key",
      "description": "OneUptime API Key",
      "password": true
    }
  ]
}
```
@tab Cursor
```json
{
  "mcpServers": {
    "oneuptime": {
      "url": "https://oneuptime.com/mcp",
      "headers": {
        "x-api-key": "your-api-key-here"
      }
    }
  }
}
```
@tab ChatGPT
```json
{
  "url": "https://oneuptime.com/mcp",
  "headers": {
    "x-api-key": "your-api-key-here"
  }
}
```
@tab Codex CLI
```bash
codex mcp add oneuptime --url https://oneuptime.com/mcp --header "x-api-key: your-api-key-here"
```
@tab Windsurf
```json
{
  "mcpServers": {
    "oneuptime": {
      "serverUrl": "https://oneuptime.com/mcp",
      "headers": {
        "x-api-key": "your-api-key-here"
      }
    }
  }
}
```
:::

## VS Code mit GitHub Copilot

VS Code 1.99 und neuer unterstützt MCP-Server nativ in GitHub Copilot Chat.

:::steps
### Prüfen, was Sie brauchen

VS Code 1.99 oder neuer, mit installierter und angemeldeter GitHub-Copilot-Erweiterung und eingeschaltetem GitHub Copilot Chat.

### Die MCP-Konfiguration öffnen

Drücken Sie `Ctrl+Shift+P` (`Cmd+Shift+P` unter macOS), tippen Sie "MCP: Open User Configuration" und drücken Sie die Eingabetaste. Das öffnet oder erzeugt die Datei `mcp.json`. Für nur einen Workspace legen Sie stattdessen `.vscode/mcp.json` darin an.

### OneUptime hinzufügen

Fügen Sie die VS-Code-Konfiguration von oben ein: die ohne Schlüssel zum Anmelden oder die mit einem API-Schlüssel.

### Den Server starten

Drücken Sie `Ctrl+Shift+P` (`Cmd+Shift+P` unter macOS), tippen Sie "MCP: List Servers" und wählen Sie **oneuptime**, um ihn zu starten. VS Code fragt beim ersten Mal, ob Sie dem Server vertrauen, und dann nach der Anmeldung oder Ihrem API-Schlüssel.

### Copilot fragen

Öffnen Sie GitHub Copilot Chat im Agent-Modus und fragen Sie zum Beispiel "Welche Monitore habe ich in OneUptime?", "Zeig mir die letzten Vorfälle" oder "Lege einen neuen Monitor für https://example.com an".
:::

## Authentifizierung

Der MCP-Server funktioniert auf drei Arten.

### Öffentliche Tools (keine Authentifizierung nötig)

Ohne API-Schlüssel und ohne Anmeldung kann ein Client die öffentlichen Tools verwenden:

- **`oneuptime_help`**: Hilfe und Anleitung zu den MCP-Tools von OneUptime
- **`oneuptime_list_resources`**: die Ressourcen und was Sie mit jeder tun können
- **`oneuptime_describe_resource`**: die Felder einer Ressource und wie Sie nach ihnen filtern, sortieren und auswählen
- **`search_docs`**: die eingebaute OneUptime-Dokumentation durchsuchen
- **`read_docs`**: eine Dokumentationsseite vollständig als Markdown lesen
- **`get_public_status_page_overview`**: die Übersicht einer öffentlichen Statusseite
- **`get_public_status_page_incidents`**: die Vorfälle einer öffentlichen Statusseite
- **`get_public_status_page_scheduled_maintenance`**: ihre Wartungsereignisse
- **`get_public_status_page_announcements`**: ihre Ankündigungen

Die Tools für öffentliche Statusseiten nehmen die ID einer Statusseite (eine UUID) oder ihren Domainnamen entgegen. Um nur diese zu verwenden, verbinden Sie sich mit der Adresse und ohne Zugangsdaten:

```json
{
  "mcpServers": {
    "oneuptime": {
      "transport": "streamable-http",
      "url": "https://oneuptime.com/mcp"
    }
  }
}
```

Die Owner einer Statusseite können den MCP-Zugriff für diese Seite ausschalten: Öffnen Sie auf der Statusseite **Freigabe & Berichte** im Abschnitt **Erweitert** ihres Seitenmenüs, öffnen Sie den Tab **MCP** und schalten Sie **MCP-Server aktivieren** aus. Der Schalter speichert, sobald er umgelegt wird. Der MCP-Zugriff ist standardmäßig eingeschaltet. Solange er ausgeschaltet ist, geben die vier Tools `get_public_status_page_*` für diese Statusseite einen Fehler zurück; die Website der Statusseite, ihr RSS-Feed und ihre öffentliche JSON-API sind nicht betroffen, und die Statusseiten-Tools, die eine Anmeldung brauchen (`get_status_page`, `list_status_pages` und so weiter), funktionieren weiter für das eigene Projekt der Seite.

### Anmelden (OAuth 2.1)

Jedes andere Tool muss wissen, wer aufruft. Ein Client, der keine Zugangsdaten sendet und eines davon aufruft, erhält `401 Unauthorized` mit einem Header `WWW-Authenticate`, der auf die Protected-Resource-Metadaten des Servers verweist. Das ist das Signal, auf das ein MCP-Client reagiert, um Sie anzumelden; `initialize`, `tools/list` und die öffentlichen Tools fragen nie danach.

Der Server implementiert die [MCP-Autorisierungsspezifikation](https://modelcontextprotocol.io/specification/latest/basic/authorization):

- **Ablauf**: OAuth 2.1 Authorization Code mit PKCE (nur `S256`). Zugriffstokens werden als `Authorization: Bearer` gesendet.
- **Erkennung**: Protected-Resource-Metadaten (RFC 9728) und Authorization-Server-Metadaten (RFC 8414). Aussteller und Ressource sind beide `https://<host>/mcp`.
- **Client-Identität**: ein Client ID Metadata Document (die Client-ID ist eine `https`-URL, die der Server abruft) oder Dynamic Client Registration (RFC 7591). Kein Client muss von einem Administrator registriert werden.
- **Geltungsbereiche**: `mcp:read` für die Tools `get_`, `list_` und `count_`; `mcp:write` fügt jedes Tool hinzu, das etwas ändert, und schließt `mcp:read` ein. Ein nur lesendes Token, das ein schreibendes Tool aufruft, erhält `403` mit `error="insufficient_scope"`.
- **Token-Laufzeiten**: Ein Zugriffstoken gilt eine Stunde. Ein Refresh-Token gilt 30 Tage und wird bei jeder Nutzung ersetzt; die Verwendung eines bereits ersetzten Refresh-Tokens beendet die Verbindung.
- **Ressourcenindikatoren** (RFC 8707): Ein Token wird für `https://<host>/mcp` ausgestellt und nirgends sonst akzeptiert.
- **Widerruf** (RFC 7009): Der Widerruf eines der beiden Tokens beendet die Verbindung.

### API-Schlüssel

Ein Agent, der unbeaufsichtigt läuft, sendet einen OneUptime-API-Schlüssel in einem dieser Header:

- `x-api-key`: Ihr OneUptime-API-Schlüssel
- `Authorization`: ein Bearer-Token mit Ihrem API-Schlüssel (z. B. `Bearer your-api-key-here`)

Beim Schema `Bearer` wird nicht zwischen Groß- und Kleinschreibung unterschieden. Eine Anfrage, die einen API-Schlüssel trägt, wird nie zur Anmeldung aufgefordert.

In OneUptime Cloud funktionieren API-Schlüssel nur, solange das Projekt im Tarif **Growth** oder höher ist. Darunter antwortet jedes Tool, das den Schlüssel braucht, mit `402` und einer Meldung, die den Tarif nennt, und dem Agenten wird gesagt, es nicht erneut zu versuchen. Nichts wird gelöscht: Der Schlüssel funktioniert unverändert wieder, sobald das Projekt wieder im Tarif Growth ist, ohne dass etwas neu verbunden werden muss. Ein Client, der durch Anmelden verbunden wurde, handelt als Person und funktioniert weiter ([API-Schlüssel und SCIM unterhalb ihres Tarifs](/docs/api-reference/api-reference#api-schlüssel-und-scim-unterhalb-ihres-tarifs)).

## Verfügbare Endpunkte

| Endpunkt | Methode | Beschreibung |
| --- | --- | --- |
| `/mcp` | POST | JSON-RPC-Anfragen für Tool-Aufrufe und andere Operationen |
| `/mcp` | GET | Ohne SSE-Header `Accept`: eine kurze JSON-Beschreibung des Servers. Mit einem: `405`, weil der zustandslose Server keinen eigenständigen SSE-Stream anbietet (Clients, die der Spezifikation folgen, machen ohne ihn weiter) |
| `/mcp` | DELETE | Tut nichts: Der Server ist zustandslos, es gibt also keine Sitzung, die zu beenden wäre |
| `/mcp/health` | GET | Health-Check |
| `/mcp/tools` | GET | Die Liste der Tools, als einfaches REST |

MCP-Clients, die sich anmelden, verwenden auch die OAuth-Endpunkte unten. Ein Client findet sie selbst; sie sind für Leute aufgeführt, die einen Client schreiben oder einen Proxy einrichten.

| Endpunkt | Methode | Beschreibung |
| --- | --- | --- |
| `/mcp/.well-known/oauth-protected-resource` | GET | Protected-Resource-Metadaten (RFC 9728). Auch unter `/.well-known/oauth-protected-resource/mcp` |
| `/.well-known/oauth-authorization-server/mcp` | GET | Authorization-Server-Metadaten (RFC 8414). Auch unter `/mcp/.well-known/oauth-authorization-server` |
| `/mcp/oauth/authorize` | GET | Autorisierungsendpunkt: wohin der Client Ihren Browser zum Anmelden schickt |
| `/mcp/oauth/token` | POST | Token-Endpunkt: tauscht einen Autorisierungscode oder ein Refresh-Token ein |
| `/mcp/oauth/register` | POST | Dynamische Client-Registrierung (RFC 7591) |
| `/mcp/oauth/revoke` | POST | Token-Widerruf (RFC 7009) |

So prüfen Sie, ob der Server läuft, und listen seine Tools auf:

```bash
curl https://oneuptime.com/mcp/health
curl https://oneuptime.com/mcp/tools
```

## Tools not available yet

This server does not offer the following tools of OneUptime's MCP server yet. They are not listed, and a client that calls one by name is told that nothing was done and which issue tracks what the tool waits on.

- **Setting things up**: `apply_setup_health_fix`, `set_up_paging`, `add_to_on_call_policy`, `invite_people`, `set_how_to_reach_me`, `add_monitors_to_status_page`, `who_is_told`, whose Ask AI setup actions are not ported yet ([issue 15674](https://github.com/OneUptime/oneuptime/issues/15674))
- **Data Security**: `query_data_security_proposals`, `draft_data_security_rule`, `scrub_data_security_finding`, `judge_data_security_finding`, `change_data_security_issue`, `set_data_store_owners`, `save_data_security_rule`, `respond_on_data_store`, `fix_data_security_issue_with_ai`, `decide_data_security_proposal`, whose Ask AI Data Security actions are not ported yet ([issue 14516](https://github.com/OneUptime/oneuptime/issues/14516))

Every other tool this page names works.

## Tools für die Vorfallreaktion

Neben den Tools für jede Art von Datensatz hat der Server Tools speziell für die Reaktion auf Vorfälle und Warnungen:

- **`acknowledge_incident`** / **`resolve_incident`**: einen Vorfall in den Zustand Acknowledged oder Resolved des Projekts versetzen, wie es die Schaltfläche im Dashboard tut
- **`acknowledge_alert`** / **`resolve_alert`**: dasselbe für Warnungen
- **`add_incident_note`**: einem Vorfall eine Notiz hinzufügen, mit `visibility: "internal"` (nur wer den Vorfall sehen kann, der Standard) oder `visibility: "public"` (auf der Statusseite veröffentlicht). Markdown wird unterstützt
- **`add_alert_note`**: einer Warnung eine interne Notiz hinzufügen

Ein typischer Ablauf: `list_incidents` → `acknowledge_incident` → mit `list_logs` untersuchen → `add_incident_note` (öffentlich) → `resolve_incident`.

Das Tool **`oneuptime_whoami`** gibt das Projekt zurück, zu dem Ihre Zugangsdaten gehören (seine ID und seinen Namen). Für einen angemeldeten Client sagt es auch, als wer er angemeldet ist und ob er Änderungen vornehmen darf. Es ist ein guter erster Aufruf, damit ein Agent sich orientiert, und da Tools zum Anlegen `projectId` aus den Zugangsdaten nehmen, muss der Agent nie eine Projekt-ID übergeben.

Das Tool **`get_setup_health`** prüft, was im Projekt falsch konfiguriert ist oder fehlt (Monitore ohne Bereitschaftsrichtlinie, unbestätigte Benachrichtigungsmethoden, getrennte Sonden, Statusseiten ohne Monitore) und gibt die empfohlene Lösung für jeden Befund zurück. Es ändert nichts. It answers a client that signed in, as the Setup health page answers a member of the project, and refuses an API key.

Das Tool **`oneuptime_call_read_tool`** führt jedes schreibgeschützte Projekt-Tool aus, das über `oneuptime_list_resources` gefunden wird — etwa `list_security_events`, `get_runbook` oder `get_data_table_lineage` — auch wenn es nicht direkt im Standard-Toolset `core` aufgeführt ist. Übergeben Sie `tool` und ein optionales Objekt `arguments`. Es ändert nichts und lehnt Schreib-Tools ab; verbinden Sie sich mit `?toolsets=all` oder einem Bereichs-Toolset, um Schreib-Tools außerhalb von `core` aufzurufen.

Das Tool **`get_data_table_freshness`** sagt einem Agenten, ob eine Tabelle, die Data Observability überwacht, aktuell ist, bevor er ihre Daten verwendet: aktuell oder verspätet gemessen am eigenen Rhythmus der Tabelle, wann sie sich zuletzt geändert hat, ihre offenen Alerts und wie der letzte Lauf jeder Pipeline verlief, die sie schreibt. Übergeben Sie `table` als `schema.table`, nur den Namen der Tabelle oder ihre ID. Es ändert nichts.

Das Tool **`get_data_table_lineage`** sagt einem Agenten, woraus eine überwachte Tabelle erstellt wird und was aus ihr erstellt wird, bevor er die Tabelle ändert oder ihren Daten vertraut: die vor- und nachgelagerten Tabellen, die verspätet oder gelöscht sind, offene Alerts haben oder deren Pipeline beim letzten Lauf fehlgeschlagen ist, die nächsten zuerst, jede mit der Zahl der Schritte bis zu ihr, dann die übrigen, die Pipelines, die ihre Quellen von außerhalb laden, und die BI-Dashboards, die auf ihr aufbauen. Es geht drei Schritte in jede Richtung, mit `depth` bis zu fünf. Übergeben Sie `table` wie für `get_data_table_freshness`. Es ändert nichts.

Das Tool **`oneuptime_move_in_list`** verschiebt eine Zeile einer geordneten Liste, etwa einen Schweregrad, einen Vorfallstatus oder einen Monitorstatus, an die Stelle einer anderen Zeile, wie es das Ziehen im Dashboard tut: Die Zeilen dazwischen rücken um eine Stelle, und es antwortet mit jeder Zeile, deren Nummer sich geändert hat. Übergeben Sie `resource` (etwa `Incident Severity`), die `id` der Zeile und `placeOfId`, die ID der Zeile, deren Stelle sie einnimmt. Wer die Nummer einer Zeile mit ihrem `update_`-Tool schreibt, platziert nur diese Zeile, neben jeder Zeile, die diese Nummer schon hat.

## Tools for investigating

These tools find out what happened in your project, from its telemetry, its infrastructure, its incidents and alerts, its monitors and SLOs, and the people who were paged. They change nothing, so a read-only connection can use them too:

- **`lookup_context`**: the project's services, its metric names and the attributes its telemetry carries, so the other tools are called with exact names
- **`search_logs`** / **`log_histogram`**: the log lines that match, and how many there are of each severity over time
- **`get_trace`** / **`query_traces`**: one trace's spans as a tree, and how long operations take and how often they fail
- **`query_metrics`**: a metric over time, as one number or as one series for each value of an attribute
- **`baseline_anomaly`**: whether a metric is normal for this hour of the week, judged by its earlier weeks
- **`top_exceptions`**: the open exceptions seen most, when each was first and last seen, and where in the code it happened
- **`get_profile_hotspots`** / **`compare_profiles`** / **`get_profile_function`**: where a profiled service spends its CPU time or memory, what took more of it after a change, and one function's part of it
- **`recent_changes`**: deploys, changes in connected cloud accounts, new exceptions, monitors that went down or up, and maintenance, in one list, the newest first
- **`get_change_details`**: one change from `recent_changes`, by its `changeId`: its service, version, commit and environment, and for a deploy whose commit is in a repository connected to OneUptime on GitHub, GitLab, Forgejo or Gitea that you can read, the commits it shipped since the service's previous deploy, with their pull or merge requests and the files they touched
- **`query_feature_flag_impact`**: whether a variant of a feature flag your telemetry names (OpenTelemetry `feature_flag.*`) did worse than the flag's baseline: its span error rate, p99 latency, exceptions per span and RUM sessions with an error, the regressions first
- **`find_code_for_exception`**: for an exception from `top_exceptions`, the repository connected to OneUptime its code is in and the files and lines its stack trace names, each with whether `read_code_file` opens it
- **`search_code`** / **`read_code_file`**: the file paths of a repository connected to OneUptime that match a part of their name, and a file's lines, numbered, on its main branch, another branch or a commit, with values that look like secrets or personal data hidden
- **`query_incidents`** / **`query_alerts`**: the open ones, or the latest, with their state, severity and owners; or one of them in full, by its ID
- **`search_incidents`** / **`search_alerts`**: past ones that say what happened, in any words, the closest first
- **`get_incident_timeline`** / **`get_alert_timeline`**: what was done about one of them, when and by whom: its state changes, notes and feed
- **`get_ai_investigation`**: what OneUptime AI's investigation of one of them found: the root cause analysis it posted to the timeline, how its latest runs went, or why none has run yet
- **`query_monitors`**: the monitors with their status, what is broken first, or one of them with its owners and when its status last changed
- **`query_slos`**: the SLOs with how they did at their last evaluation, or one of them with its rules and its error budget policy
- **`query_on_call_policies`** / **`get_on_call_status`** / **`query_on_call_pages`**: whom each on-call policy pages, who is on call now, and the pages that were sent and who acknowledged them. Who was notified is each person's own to read, so signed in you see whether you were, and an API key is refused `query_on_call_pages`
- **`query_runbooks`**: the runbooks, or one of them with what each step does and how its latest runs went
- **`query_rum_applications`** / **`query_rum_web_vitals`**: the applications people use and whether data comes from each, and how quickly the pages of one show, against the time before
- **`query_ai_insights`**: the early warnings OneUptime AI found in the telemetry (new or spiking exceptions, error-log spikes, slower traces, drifting metrics), the latest first, with how each was triaged; or one of them with its evidence
- **`list_ai_insights`**: the same insights as the closed-loop toolset lists them: by severity, type and verdict too, with the AI runs that triaged and fixed each and a link to each, or one of them with its evidence
- **`list_auto_remediation_suggestions`**: the fixes OneUptime AI proposed for the incidents and alerts you can see, the latest first: each with its runbook or command plan, why AI proposed it, whether it ran and whether the fix held. By incident, alert, status or verification
- **`list_code_tasks`**: what people and OneUptime asked AI to do in the code of the repositories you can read, the latest first, as **Code** lists it: each request's state, its latest reply, its pull request and the lines it changed. In one repository, by state, title or number, or the pull requests' production reviews
- **`get_ai_outcomes`**: what OneUptime AI's work came to over the last twelve weeks, as **AI** > **Results** shows it: the pages it kept from waking people, the fixes production verified, the root causes people confirmed, what it did for Data Security and the leaks caught before they merged, week by week. With `part` and `outcome`, the records one of those numbers counts
- **`query_telemetry_resources`** / **`query_resource_telemetry`**: the infrastructure the project watches (hosts, clusters, Docker and Podman hosts, virtualization and storage, databases, network devices, serverless functions, IoT fleets and cloud resources) and when each was last seen, and one resource's metrics, log volume or operations
- **`query_containers`**: the containers of a Docker or Podman host: those that stopped reporting first, then the ones that use the most CPU or memory, or restart most
- **`search_security_events`** / **`security_event_summary`**: what was done, by whom and to what, and how many events there were of each class and severity. These two name addresses and people, which every other tool's answer leaves out

A tool reads what the API key or the person signed in may read in the dashboard, and nothing more. Its answer leaves out secrets, and personal data but for the security events', and links to the dashboard page that shows the same. To list them all, connect with `?toolsets=sre`.

The **`confirm_or_dismiss_insight`** tool does what the **Confirm** and **Dismiss** buttons of an insight do: `verdict: "Confirmed"` says the finding was worth raising, and `verdict: "Dismissed"` says it was not and closes the insight. Confirming a dismissed insight opens it again. Your answers tell OneUptime which of its findings help. It changes the insight, so a read-only connection cannot use it; to list it, connect with `?toolsets=closed-loop`.

The **`start_code_task`** tool asks AI to work in a repository, as the request box in **Code** does: `message` says what to investigate or fix, and an `incidentId`, `alertId` or `aiInsightId` gives it what you are looking at. It is held to what asking in **Code** is held to: the project's plan, permission to edit the repository, AI switched on in the project, the repository's connection, an LLM provider, the day's limits and a Runner online. The task starts from the repository's main branch, or from `baseBranch`, and opens a pull request when it changes code; `list_code_tasks` shows how it goes. It starts work, so a read-only connection cannot use it; to list it, connect with `?toolsets=closed-loop`.

The **`watch_pull_request_in_production`** tool asks OneUptime to follow a pull request it did not open, a person's or another agent's, through its merge and deploy to a production verdict: `pullRequestUrl`, or `codeRepositoryId` and `pullRequestNumber`, names it, and `checkType` says what production must show, such as an exception that stops or a span that gets faster. The **`get_pull_request_production_verdict`** tool reads where a followed pull request stands: not started, waiting for its deploy, watching, verified, regressed or unverifiable, with what was deployed and when. Watching a pull request changes what OneUptime follows, so a read-only connection can only read verdicts.

The **`trigger_runbook`** tool starts a run of a runbook, as **Run** on its page does: `runbookId` names it, an `incidentId`, `alertId` or `scheduledMaintenanceId` links the run to what it is about, and `inputs` gives its steps their values. It is held to what starting a run in the dashboard is held to: permission to run runbooks, a grant whose labels reach the runbook, an incident, alert or maintenance event you can read, and for a private incident or alert, its owners. It starts work, so a read-only connection cannot use it; to list it, connect with `?toolsets=closed-loop` or `?toolsets=workflows`.

The **`trigger_workflow`** tool runs a workflow, as **Run Workflow** in its Builder does: `workflowId` names it, `data` gives its trigger what to run with, `isDryRun` runs it without the steps that change things, and `failOnUnresolvedReferences` stops it on a `{{...}}` reference that resolves to nothing. A workflow whose trigger acts on a record takes the record by its number, such as `INC-8`, or by its ID. It is held to what running a workflow in the dashboard is held to: permission to run workflows, a grant whose labels reach the workflow, and the permissions the workflow runs with. A workflow that is off runs only when a person starts it, as a test run, so an API key cannot start one. It starts work, so a read-only connection cannot use it; to list it, connect with `?toolsets=closed-loop` or `?toolsets=workflows`.

## Tools zum Einrichten

Der Server hat auch die Einrichtungsaktionen von KI fragen, je ein Aufruf: das, was Sie einrichten, statt eines Datensatzes nach dem anderen. Jede legt die Datensätze an, die KI fragen und die geführten Einrichtungen für dieselben Antworten anlegen, mit denselben Prüfungen:

- **`set_up_website_monitoring`**: eine Website- oder API-Überwachung für eine Adresse, die einen Vorfall eröffnet, wenn die Adresse nicht antwortet oder mit einem Fehler antwortet. Sie gehört Ihnen, und eine Adresse, die bereits ein Monitor prüft, bekommt keinen zweiten
- **`set_up_service_monitor`**: eine der Überwachungen, die die geführte Telemetrie-Einrichtung für einen Dienst empfiehlt, der Telemetrie sendet: für fehlschlagende Anfragen, langsame Anfragen, unbehandelte Ausnahmen oder einen Anstieg der Fehlerprotokolle. Sie eröffnet eine Warnung für Ihr Team, und eine Überwachung, die der Dienst bereits hat, bekommt keine zweite
- **`set_up_paging`**: in einem Projekt, das noch niemanden alarmiert, seine erste Bereitschaftsrichtlinie, die Sie und die genannten Personen und Teams bei jedem neuen Vorfall und jeder neuen Warnung alarmiert
- **`add_to_on_call_policy`**: Mitglieder und Teams, die einer Bereitschaftsrichtlinie des Projekts hinzugefügt werden, auf einer ihrer Stufen oder als neue Stufe, die sie alarmiert, wenn niemand bestätigt. Wen eine Stufe bereits alarmiert, wird nicht doppelt hinzugefügt. Eingeladene, die noch nicht beigetreten sind, werden mit der Adresse hinzugefügt, an die ihre Einladung ging, und alarmiert, sobald sie beitreten. Eine Adresse ohne Einladung in das Projekt wird nicht hinzugefügt
- **`invite_people`**: Personen, die per E-Mail in das Projekt eingeladen werden. Jede bekommt eine Einladungs-E-Mail in Ihrem Namen, und eine Adresse, die bereits im Projekt ist, wird nicht erneut eingeladen. Alarmiert werden sie erst, sobald sie beitreten, und `add_to_on_call_policy` kann sie schon vorher mit ihrer Adresse einer Bereitschaftsrichtlinie hinzufügen
- **`set_how_to_reach_me`**: wie Alarme Sie erreichen, etwa sofort per SMS und nach fünf Minuten per Anruf. Es ersetzt Ihre Einstellungen unter Wie ich erreichbar bin und nutzt nur die Methoden, die Sie bestätigt haben. Eine Nummer für SMS oder Anrufe, die ein Administrator für Sie hinzugefügt hat, zählt hier als bestätigt, wenn Ihr Server Alarme an sie sendet, bevor Sie sie bestätigen
- **`publish_status_page`**: eine öffentliche Statusseite, die die genannten Monitore zeigt
- **`add_monitors_to_status_page`**: Monitore auf einer Statusseite, die das Projekt bereits hat
- **`who_is_told`**: wer informiert wird, wenn ein Monitor ausfällt, und was verhindern würde, dass jemand erreicht wird. Es ändert nichts

Sie handeln als Sie, angemeldet mit OAuth: Ein API-Schlüssel eines Projekts kann die acht nicht nutzen, die etwas anlegen. Ihr Client fragt Sie vor jedem davon, und seine Antwort sagt, was angelegt wurde. Was fehlt, etwa eine Berechtigung, eine Adresse oder Platz im Tarif, wird gesagt, bevor etwas angelegt wird.

## Werkzeuge für Datensicherheit

Der Server hat auch [die Datensicherheitsaktionen von KI fragen](/docs/data-security/integrations#ki-fragen), je ein Aufruf. Jede nimmt genau die Änderung vor, die ihre Schaltfläche in der Datensicherheit vornimmt, als Sie und mit Ihren Berechtigungen, nach denselben Prüfungen:

- **`query_data_security_proposals`**: was OneUptime AI vorschlägt und auf eine Person wartet, die riskantesten zuerst. Mit `which: "data-types"` die Datentypen, die es gefunden hat und nach denen Scans noch nicht suchen: jeweils Name, Kategorie und Sensibilität, wie er belegt wurde und die Datenspeicher und Felder, in denen er steht, nie ein Wert. Es ändert nichts
- **`draft_data_security_rule`**: eine aus einem Satz entworfene Residenz-, Eigentümer- oder Beschriftungsregel, etwa „Personenbezogene Daten aus der EU müssen in der EU bleiben“, mit den Datenspeichern, die sie heute trifft. Es ändert nichts
- **`scrub_data_security_finding`**: **Bereinigen** für einen Befund in der Telemetrie
- **`judge_data_security_finding`**: **Bestätigen**, oder **Nicht sensibel** mit einer Begründung, und dasselbe für ähnliche Befunde
- **`change_data_security_issue`**: **Wieder öffnen**, **Zuweisen**, **Risiko akzeptieren** oder **Kein Problem**
- **`set_data_store_owners`**: die Eigentümer eines Datenspeichers, hinzugefügt oder entfernt
- **`save_data_security_rule`**: eine Regel, die `draft_data_security_rule` entworfen hat
- **`respond_on_data_store`**: eine Reaktionsaktion über die Cloud-Verbindung des Datenspeichers, etwa **Öffentlichen Zugriff sperren**
- **`fix_data_security_issue_with_ai`**: **Mit KI beheben**, ein Pull Request, den jemand prüft und zusammenführt
- **`decide_data_security_proposal`**: **Genehmigen** oder **Ausblenden** für einen Vorschlag

KI fragen fragt vor einigen davon in jedem Modus eine Person, auf einer Karte, die sagt, was sich ändert, was nicht mehr funktioniert und was es kostet: eine Reaktion auf einen Datenspeicher, **Nicht sensibel**, **Risiko akzeptieren**, **Kein Problem**, das Ändern der Eigentümer eines Datenspeichers, das Speichern einer Regel, die Entscheidung über einen Vorschlag, eine Bereinigung, die etwas liest, und **Bestätigen** in einem Projekt, das bei einem kritischen Problem jemanden alarmiert. Dieser Server kann Ihnen diese Karte nicht zeigen, daher lehnt er diese ab, sagt, warum, und nennt die Seite in OneUptime, auf der Sie die Änderung vornehmen. Nichts läuft je ohne sie.

Für die Tools zum Anlegen, Aktualisieren und Löschen gilt dasselbe, für einen mit OAuth angemeldeten Client ebenso wie für einen API-Schlüssel, unabhängig von seinen Berechtigungen: Ein Schreibvorgang, der eine dieser Änderungen vornimmt, wird mit denselben Worten abgelehnt, und die Antwort nennt dieselbe Seite. `update_data_security_issue` setzt `status` nicht auf `Accepted` oder `Not an issue`, `update_data_store_finding` schaltet `isSuppressed` nicht ein, und auch `isConfirmed` nicht, wo bei einem kritischen Problem jemand alarmiert wird, und `create_residency_rule` speichert keine Regel. Ebenso wenig nehmen sie vor, was OneUptime AI erst nach Rückfrage bei einer Person tut, gleich, was seine Regeln sagen: ein Datentyp, der in `disabledDataTypeIds` ausgeschaltet wird, eine Stelle, die in `scanExclusions` aus den Scans eines Datenspeichers ausgenommen wird, oder ein Schritt eines Sicherheits-Playbooks, der eine Bedrohung eindämmt oder auf einen Datenspeicher reagiert, ohne dass jemand ihn genehmigt. Und `update_label` benennt eine Beschriftung, die auf Produktion lautet, etwa `Production` oder `env: prod`, nicht so um, dass sie nicht mehr darauf lautet, und `delete_label` löscht keine solche: Eine solche Beschriftung hält die Cloud-Ressourcen, die sie trägt, von Abschaltzeitplänen und von KI-Regeln fern, die ohne Rückfrage handeln, und die Ablehnung nennt **Projekteinstellungen → Grundlegend → Beschriftungen**, wo Sie die Änderung vornehmen.

Jeder andere Schreibvorgang wird wie bisher vorgenommen: ein Problem, das wieder geöffnet, zugewiesen oder behoben wird, ein Befund, der wieder als sensibel markiert wird, eine Regel, die umbenannt oder ausgeschaltet wird, ein Datentyp, der wieder eingeschaltet wird, jede andere Beschriftung, die umbenannt oder gelöscht wird. `oneuptime_describe_resource` sagt, welche Schreibvorgänge einer Ressource abgelehnt werden, und dem Agenten wird gesagt, keinen davon erneut zu versuchen und ihn auch nicht auf anderem Weg vorzunehmen.

Die anderen handeln als Sie, angemeldet mit OAuth: Ein Projekt-API-Schlüssel kann sie nicht verwenden und nutzt nur die beiden, die nichts ändern. Auf einem selbst gehosteten Server lässt `MCP_READ_ONLY=true` nur die Werkzeuge übrig, die nichts ändern, und `MCP_ALLOW_DESTRUCTIVE=false` lehnt das Entfernen der Eigentümer eines Datenspeichers ab, das sie löscht.

## Telemetrie abfragen

Logs, Metriken, Traces (Spans), Ausnahmen, Monitor-Logs und die anderen Arten von Telemetrie gibt es als nur lesende Tools `list_` und `count_` (`list_logs`, `list_metrics`, `list_spans`, `list_exception_instances`, `list_monitor_logs` und ihre `count_`-Gegenstücke). Telemetrie kommt über OpenTelemetry herein, daher gibt es keine Tools zum Anlegen.

Fragen Sie Telemetrie immer mit einem Zeitraum ab. Ein Abfragefeld nimmt einen Wert oder ein Operator-Objekt entgegen:

```json
{
  "query": {
    "time": { "_type": "GreaterThan", "value": "2026-07-04T00:00:00.000Z" }
  },
  "sort": { "time": "DESC" },
  "limit": 50
}
```

Die Operatoren sind `EqualTo`, `NotEqual`, `IsNull`, `NotNull`, `EqualToOrNull`, `GreaterThan`, `LessThan`, `GreaterThanOrEqual`, `LessThanOrEqual`, `InBetween`, `Search` und `Includes`. Sortierwerte sind `"ASC"` oder `"DESC"`.

Die Tools `list_` und `count_` nehmen jedes Feld entgegen. So bleibt die Liste der Tools klein genug, dass ein Client sie auf einmal laden kann. Um die Felder einer Ressource zu sehen, was jedes bedeutet und welche Operatoren es nimmt, ruft ein Agent `oneuptime_describe_resource` mit der Ressource oder einem ihrer Tools auf, etwa `Incident` oder `list_incidents`.

Die anderen `list_`-Tools, für Vorfälle, Monitore und jede andere Art von Datensatz, sortieren so, wie die API es tut: Ein Feld nimmt eine Richtung oder `{ "direction": "DESC", "nulls": "LAST" }`, um die Datensätze ohne Wert darin ans Ende zu stellen, und eine Beziehung zu einem Datensatz sortiert nach einem Feld des Datensatzes, den sie nennt, wie in `{ "incidentSeverity": { "order": "ASC" } }`. `oneuptime_describe_resource` markiert jede solche Beziehung mit `sort` und nennt die Felder, nach denen sie sortiert, unter `sortBy`.

## Feldauswahl und Paginierung

Die Tools `get_` und `list_` nehmen ein optionales Array `select` mit Feldnamen entgegen. Standardmäßig kommt jedes lesbare Feld zurück, außer den schweren (JSON, sehr langer Text und HTML-Spalten), die in `select` angefordert werden müssen. Ein Zustand, ein Status oder ein Schweregrad kommt mit seinem Namen neben seiner ID zurück: `currentIncidentState` eines Vorfalls als `{"_id": ..., "name": "Resolved", "isResolvedState": true}`, sein `incidentSeverity` mit seinem `name`, Zustand und Schweregrad einer Warnung ebenso, und `currentMonitorStatus` eines Monitors mit der Angabe, ob er betriebsbereit oder offline ist. So kann ein Agent allein mit `list_incidents` sagen, welche Vorfälle noch offen sind und wie schwer jeder ist.

Listen-Tools blättern mit `limit` (standardmäßig 10, höchstens 100) und `skip`, und jede Listenantwort sagt genau, was sie zurückgegeben hat:

```json
{
  "returnedCount": 10,
  "totalCount": 42,
  "skip": 0,
  "limit": 10,
  "hasMore": true,
  "data": ["..."]
}
```

## Anwendungsbeispiele

### Alltägliche Fragen

```text
"What's the current status of all my monitors?"
"Show me incidents from the last 24 hours"
"List the teams in this project"
"Show me our on-call policies"
```

### Monitore und Vorfälle

```text
"Create a new website monitor for https://example.com that checks every 5 minutes"
"Set up an API monitor for https://api.example.com/health with a 30-second timeout"
"Disable the monitor for staging.example.com while we're doing maintenance"
"Create a high-priority incident for the database outage affecting user authentication"
"Add a note to incident #123 saying 'Database connection restored, monitoring for stability'"
"Mark incident #456 as resolved"
```

### Statusseiten

```text
"Update our status page to show 'Investigating Payment Issues' for the payment service"
"Create a status page announcement about scheduled maintenance this weekend"
```

### Abfragen öffentlicher Statusseiten (kein API-Schlüssel nötig)

Diese funktionieren ohne Zugangsdaten, allein mit den Tools für öffentliche Statusseiten:

```text
"What's the current status of status.example.com?"
"Show me recent incidents from the OneUptime status page"
"Are there any maintenance events on status.acme.com?"
"Get the latest announcements from my public status page with ID abc123-..."
```

### Mehrere Schritte auf einmal

```text
"Create a scheduled maintenance window for Saturday 2-4 AM, disable all monitors for api.example.com during that time, and update the status page"
"Show me all monitors that have been down in the last hour, create incidents for any that don't already have one"
```

## Berechtigungen von API-Schlüsseln

| Was der Agent tut | Unter **Zugriff** wählen |
| --- | --- |
| Liest nur | **Betrachter**, oder fügen Sie auf der Seite des Schlüssels Leseberechtigungen hinzu |
| Legt auch an, aktualisiert und löscht | **Projektadministrator**, oder fügen Sie auf der Seite des Schlüssels die Rolle Projektadministrator hinzu |

Geben Sie jedem Schlüssel das Minimum, das er braucht, rotieren Sie Schlüssel regelmäßig, verwenden Sie für jede Umgebung einen eigenen Schlüssel und beobachten Sie in OneUptime, was jeder Schlüssel tut.

## Konfiguration bei Selbst-Hosting

Die Anmeldung funktioniert auf einer selbst gehosteten Instanz ohne weiteres Zutun. Zwei Einstellungen ändern sie:

| Umgebungsvariable | Helm-Wert | Was sie bewirkt |
| --- | --- | --- |
| `DISABLE_MCP_OAUTH` | `mcpOAuth.disabled` | Auf `true` setzen, um die Anmeldung auszuschalten. Die OAuth-Endpunkte werden nicht mehr bereitgestellt, und der MCP-Server akzeptiert nur noch API-Schlüssel. Nichts wird gelöscht; verbundene Clients funktionieren wieder, wenn sie wieder eingeschaltet wird. |
| `DISABLE_MCP_OAUTH_CLIENT_ID_METADATA_DOCUMENTS` | `mcpOAuth.disableClientIdMetadataDocuments` | Auf `true` setzen auf einer Instanz, die das Internet nicht erreicht. Ein Client kann sich mit einer URL ausweisen, die OneUptime abruft; mit dieser Einstellung registrieren sich Clients stattdessen direkt bei Ihrer Instanz, was keine ausgehende Anfrage braucht. |

Wenn Sie einen eigenen Reverse Proxy vor OneUptime betreiben, leiten Sie `/.well-known/oauth-protected-resource` und `/.well-known/oauth-authorization-server` (und alles darunter) zusammen mit `/mcp` an OneUptime weiter. Der mitgelieferte Ingress tut das bereits.

Der Server baut jede OAuth-URL aus den Einstellungen `HOST` und `HTTP_PROTOCOL`, daher müssen sie zu der Adresse passen, über die Leute Ihre Instanz erreichen.

## Fehlerbehebung

### Probleme bei der Anmeldung

- **Der Client fordert mich nie zur Anmeldung auf**: Der Client unterstützt MCP-Autorisierung vielleicht nicht, oder er ist mit einem API-Schlüssel-Header konfiguriert, der Vorrang hat. Entfernen Sie den Header, um sich stattdessen anzumelden.
- **Mein Projekt ist auf der Autorisierungsseite ausgegraut**: Die Seite sagt neben dem Projektnamen, warum: Der Tarif des Projekts umfasst das Verbinden von MCP-Clients nicht, das Projekt verlangt SSO und dieser Browser hat sich nicht per SSO dort angemeldet, oder Ihr Team ist für das Verbinden von Clients gesperrt.
- **Ein Tool wird als "read-only" abgelehnt**: Der Client wurde nur lesend autorisiert. Verbinden Sie ihn erneut und wählen Sie **Lesen und Schreiben**.
- **Der Client funktioniert nicht mehr**: Er wurde getrennt, 30 Tage lang nicht genutzt, Sie wurden aus dem Projekt entfernt, oder die SSO-Anmeldung des Projekts ist abgelaufen oder sein Anbieter wurde ausgeschaltet. Verbinden Sie ihn erneut.
- **Selbst gehostet - der Client sagt, er finde den Autorisierungsserver nicht**: Prüfen Sie, ob `HOST` und `HTTP_PROTOCOL` zu Ihrer öffentlichen Adresse passen und ob Ihr Proxy die Pfade `/.well-known/oauth-*` weiterleitet.

### Berechtigungsfehler

Der API-Schlüssel oder, bei einem angemeldeten Client, Ihr eigenes Konto braucht die richtigen Berechtigungen: Lesezugriff, um Datensätze aufzulisten, Schreibzugriff, um sie anzulegen und zu aktualisieren, und Löschzugriff, um sie zu entfernen.

### Verbindungsprobleme

Prüfen Sie, ob die OneUptime-Adresse stimmt und erreichbar ist, ob der API-Schlüssel gültig ist und ob der Health-Endpunkt antwortet (siehe [Verfügbare Endpunkte](#verfügbare-endpunkte)).

### Ungültiger API-Schlüssel

- Prüfen Sie den API-Schlüssel in Ihren OneUptime-Einstellungen, ohne zusätzliche Leerzeichen oder Zeichen
- Prüfen Sie, ob der Schlüssel nicht abgelaufen ist
- In OneUptime Cloud bedeutet ein `402`, das sagt, API-Schlüssel bräuchten den Growth-Tarif, dass das Projekt darunter liegt: Stufen Sie das Projekt unter **Projekteinstellungen → Abrechnung und Rechnungen → Abrechnung** hoch, und derselbe Schlüssel funktioniert wieder

### Sitzungsfehler

Der MCP-Server ist zustandslos: Er vergibt und verfolgt keine Sitzungs-IDs, sodass jede Anfrage gegen jedes Replikat funktioniert. Ein Client, der einen Header `mcp-session-id` von einer älteren Serverversion sendet, kann ihn weglassen; er wird ignoriert. Aktualisieren Sie eine ältere Client-Konfiguration, die erwartet, dass der Server eine Sitzungs-ID zurückgibt.

## Verfügbare Ressourcen

| Bereich | Datensätze mit Tools zum Anlegen, Abrufen, Auflisten, Aktualisieren, Löschen und Zählen |
| --- | --- |
| Überwachung | Monitor, Monitor Status, Monitor Status Event |
| Vorfälle | Incident, Incident State, Incident Severity, Incident State Timeline, Incident Public Note, Incident Internal Note, Incident Alert, Postmortem Action Item, Postmortem Comment, Postmortem Status, Postmortem Version |
| Warnungen | Alert, Alert State, Alert Severity, Alert State Timeline, Alert Internal Note |
| Statusseiten | Status Page, Status Page Announcement |
| Geplante Wartung | Maintenance Event, Scheduled Maintenance State, Scheduled Maintenance State Timeline |
| Teams und Bereitschaft | Team, On-Call Policy, On-Call Schedule |
| Labels | Label |
| Dienste, SLOs und Hosts | Service, Service Level Objective, Host |
| Workflows und Runbooks | Workflow, Runbook |
| Sicherheit | Security Case, Security Case Evidence, Security Case Note, Security Case Priority, Security Case Status, Security Case Task, Security Detection, Security Playbook |
| Datensicherheit | Data Store, Data Store Finding, Data Store Access Entry, Data Security Identity, Data Flow, Data Security Issue, Data Security Scan, Data Security Setting, Check Setting, Compliance Setting, Custom Data Type, Residency Rule |
| Datenbeobachtbarkeit | Data Asset, Data Check, Data Observability Setting, Data Pipeline, Data Product, Data Reconciliation, BI Tool, BI Dashboard, Warehouse Job |
| Cloud | Cloud Budget, Cloud Cost Group, Cloud Cost Line Item, Cloud Cost Report, Cloud Cost View, Required Tag |

| Bereich | Telemetrie, nur mit Tools zum Auflisten und Zählen |
| --- | --- |
| Beobachtbarkeit | Log, Metric, Span, Exception Instance, Monitor Log |
| Sicherheit | Security Event, Threat Intel Indicator |
| Änderungen und Kosten | Change Event, Kubernetes Cost Allocation |

Die Tools heißen in Snake Case: `create_incident`, `get_incident`, `list_incidents`, `update_incident`, `delete_incident` und `count_incidents`, oder `list_logs` und `count_spans` für Telemetrie. `create_incident` und `create_alert` nehmen außerdem `ownerUsers` und `ownerTeams`: die IDs der Benutzer und Teams, denen der Datensatz von Anfang an gehört und die erfahren, dass er erstellt wurde.

## Nächste Schritte

:::cards
- [KI fragen](/docs/ai/ask-ai): Fragen Sie stattdessen innerhalb von OneUptime nach Ihrem Projekt.
- [OneUptime-API-Referenz](/docs/api-reference/api-reference): Die REST-API hinter jedem Tool.
- [Berechtigungen](/docs/permissions/index): Was eine Rolle, ein Team oder ein API-Schlüssel darf.
:::
