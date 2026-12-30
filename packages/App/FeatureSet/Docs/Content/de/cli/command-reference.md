# Befehlsreferenz

Jeder Befehl der CLI `oneuptime`, mit seinen Argumenten, Optionen und Standardwerten. Hängen Sie `--help` an einen Befehl, um dasselbe in Ihrem Terminal zu sehen.

:::cards
- [Globale Optionen](#globale-optionen): Die Optionen, die jeder Befehl nimmt.
- [Anmeldung und Kontexte](#anmeldung-und-kontexte): login und die context-Befehle.
- [Ressourcenbefehle](#ressourcenbefehle): Die Operationen, Felder und Aktionen jeder Ressource.
- [Weitere Befehle](#weitere-befehle): deploy, dbt upload, dsym upload, data-checks apply, whoami, resources, version und help.
:::

## Die Befehle

```mermaid title="Die Befehle der CLI oneuptime"
flowchart LR
    O["oneuptime"] --> L["login"]
    O --> C["context"]
    C --> C1["list<br/>use<br/>current<br/>delete"]
    O --> R["incident, monitor<br/>und jede Ressource"]
    R --> R1["list<br/>get<br/>create<br/>update<br/>delete<br/>count<br/>count-by-group<br/>fields"]
    R --> R2["acknowledge<br/>resolve<br/>start<br/>end<br/>add-note"]
    O --> D["dbt"]
    D --> D1["upload"]
    O --> S["dsym"]
    S --> S1["upload"]
    O --> U["deploy<br/>whoami<br/>resources<br/>version<br/>help"]
```

## Globale Optionen

| Option | Was sie tut | Standard |
| --- | --- | --- |
| `--api-key <key>` | Der API-Schlüssel für diesen Befehl | `ONEUPTIME_API_KEY`, dann der Schlüssel des Kontexts |
| `--url <url>` | Die Adresse Ihrer OneUptime-Instanz für diesen Befehl | `ONEUPTIME_URL`, dann die URL des Kontexts |
| `--context <name>` | Der gespeicherte Kontext für diesen Befehl | Der aktuelle Kontext |
| `-o, --output <format>` | `json`, `table`, `wide` oder `yaml` | `table` im Terminal, `json` in einer Pipe |
| `--json` | Dasselbe wie `-o json` | |
| `-q, --quiet` | Gibt nur Ressourcen-IDs aus, eine pro Zeile | |
| `--no-color` | Gibt ohne Farben aus | Farben, außer `NO_COLOR` ist gesetzt |
| `-V, --version` | Gibt die Version der CLI aus | |
| `-h, --help` | Zeigt die Hilfe eines Befehls | |

Die Optionen stehen vor oder hinter dem Befehl: `oneuptime --context staging incident list` und `oneuptime incident list --context staging` tun dasselbe.

Jeder Befehl nimmt `-o` und `--json` an, daher lassen die Tabellen unten sie weg. Ein Befehl, dessen Antwort ein Satz ist, etwa `delete`, gibt den Satz aus, es sei denn, `-o json` oder `--json` verlangt JSON: siehe [Ausgabeformate](/docs/cli/output-formats#json).

## Anmeldung und Kontexte

### `oneuptime login`

Überprüft und speichert einen API-Schlüssel und eine Adresse als Kontext und macht ihn zum aktuellen Kontext. Siehe [Anmelden](/docs/cli/authentication#anmelden).

```bash
oneuptime login [api-key] [instance-url] [--context-name <name>] [--api-key-stdin] [--skip-verify]
```

| Argument oder Option | Erforderlich | Was es ist | Standard |
| --- | --- | --- | --- |
| `[api-key]` | Nein | Ein API-Schlüssel Ihres Projekts (wird bei Weglassen abgefragt) | |
| `[instance-url]` | Nein | Die Adresse Ihrer OneUptime-Instanz, etwa `https://oneuptime.com` | |
| `--context-name <name>` | Nein | Der Name, unter dem der Kontext gespeichert wird | `default` |
| `--api-key-stdin` | Nein | Den API-Schlüssel aus der Standardeingabe lesen | |
| `--skip-verify` | Nein | Zugangsdaten ohne Überprüfung gegen OneUptime speichern | |

### `oneuptime context list`

Listet die gespeicherten Kontexte auf; `*` markiert den aktuellen. API-Schlüssel werden nie aufgelistet: JSON gibt für jeden Kontext `name`, `apiUrl` und `isCurrent`.

```bash
oneuptime context list
```

### `oneuptime context use`

Macht einen gespeicherten Kontext zum aktuellen.

```bash
oneuptime context use <name>
```

| Argument | Erforderlich | Was es ist |
| --- | --- | --- |
| `<name>` | Ja | Der Name eines gespeicherten Kontexts |

### `oneuptime context current`

Zeigt Namen und URL des aktuellen Kontexts und seinen API-Schlüssel, von dem alles außer den ersten vier und letzten vier Zeichen verborgen ist.

```bash
oneuptime context current
```

### `oneuptime context delete`

Löscht einen gespeicherten Kontext. War es der aktuelle, wird der erste verbleibende Kontext zum aktuellen.

```bash
oneuptime context delete <name>
```

| Argument | Erforderlich | Was es ist |
| --- | --- | --- |
| `<name>` | Ja | Der Name eines gespeicherten Kontexts |

## Ressourcenbefehle

`<resource>` ist der Befehl einer Art von Datensatz aus der Tabelle unter [Ressourcen](#ressourcen), etwa `incident` oder `monitor`. Eine Ressource hat die Operationen, die die API für sie annimmt, die meisten alle sieben, und `oneuptime <resource> --help` listet ihre eigenen auf. Beispiele finden Sie unter [Ressourcenoperationen](/docs/cli/resource-operations).

### `oneuptime <resource> list`

Listet Datensätze auf, die neuesten zuerst. Beschriftungen werden stattdessen nach Namen aufgelistet, nummerierte Beschriftungen zuerst (`2. Team` vor `10. Owner`). Datensätze, die Sie per Ziehen ordnen, etwa Vorfallsstatus, werden in dieser Reihenfolge aufgelistet.

```bash
oneuptime <resource> list [--query <json>] [--limit <n>] [--skip <n>] [--sort <json>] [--fields <names>] [--all]
```

| Option | Was sie tut | Standard |
| --- | --- | --- |
| `--query <json>` | Ein Filter, als JSON | Jeder Datensatz, den der Schlüssel lesen darf |
| `--limit <n>` | Die meisten zurückzugebenden Datensätze, bis zu 10.000 | `10` |
| `--skip <n>` | Wie viele Datensätze zuerst übersprungen werden | `0` |
| `--sort <json>` | Die Reihenfolge, als JSON: `{"<field>":"ASC"}` oder `{"<field>":"DESC"}` | Die neuesten zuerst |
| `--fields <names>` | Die zurückzugebenden Felder, durch Kommas getrennt; ein Feld eines verknüpften Datensatzes nach einem Punkt, wie in `currentIncidentState.name` | Jedes Feld, das der Schlüssel lesen darf |
| `--all` | Jeder passende Datensatz, 100 auf einmal, bis zu 100.000, anstelle von `--limit` und `--skip`. Nur Datensätze: Telemetrie hat kein `--all` | |

### `oneuptime <resource> get`

Liest einen Datensatz.

```bash
oneuptime <resource> get <id> [--fields <names>]
```

| Argument oder Option | Erforderlich | Was es ist |
| --- | --- | --- |
| `<id>` | Ja | Die ID des Datensatzes, eine UUID |
| `--fields <names>` | Nein | Die zurückzugebenden Felder, durch Kommas getrennt. Standard: jedes Feld, das der Schlüssel lesen darf |

### `oneuptime <resource> create`

Erstellt einen Datensatz und gibt ihn aus.

```bash
oneuptime <resource> create [--<field> <value>]... [--data <json>] [--file <path>]
```

| Option | Erforderlich | Was es ist |
| --- | --- | --- |
| `--<field> <value>` | Die Felder, die ein Erstellen angeben muss | Der Wert eines Felds: `--title <text>`, `--incident-severity-id <id>`, `--labels <ids>`. `oneuptime <resource> create --help` listet sie auf. Nur Datensätze |
| `--data <json>` | Nein | Der Datensatz, als JSON |
| `--file <path>` | Nein | Eine JSON-Datei mit dem Datensatz. Zusammen mit `--data` angegeben, wird die Datei verwendet |

Die Flags gelten zusätzlich zu `--data` oder `--file`. Ein Feld, das eine Person über ihre Benutzer-ID nennt, hat auch ein Flag, das sie über ihre E-Mail-Adresse nennt: `--user-email` neben `--user-id`.

### `oneuptime <resource> update`

Ändert die Felder, die Sie angeben.

```bash
oneuptime <resource> update <id> [--<field> <value>]... [--data <json>] [--file <path>]
```

| Argument oder Option | Erforderlich | Was es ist |
| --- | --- | --- |
| `<id>` | Ja | Die ID des Datensatzes |
| `--<field> <value>` | Nein | Ein zu änderndes Feld: `oneuptime <resource> update --help` listet sie auf. Nur Datensätze |
| `--data <json>` | Nein | Die zu ändernden Felder, als JSON |
| `--file <path>` | Nein | Eine JSON-Datei mit den zu ändernden Feldern. Zusammen mit `--data` angegeben, wird die Datei verwendet |

### `oneuptime <resource> delete`

Löscht einen Datensatz. Fragt im Terminal nach einer Bestätigung und erfordert `--force` oder `-y` im nicht interaktiven Modus.

```bash
oneuptime <resource> delete <id> [--force] [-y, --yes] [--workflows-run-as <value>] [--workflows-run-as-custom-role-id <id>]
```

| Argument oder Option | Erforderlich | Was es ist |
| --- | --- | --- |
| `<id>` | Ja | Die ID des Datensatzes |
| `--force` | Nein | Bestätigung überspringen (im nicht interaktiven Modus erforderlich) |
| `-y, --yes` | Nein | Bestätigung überspringen (Alias für `--force`) |
| `--workflows-run-as <value>` | Nein | Nur benutzerdefinierte Rollen: womit die Workflows, die mit der Rolle laufen, laufen, sobald sie gelöscht ist, `Default` oder `CustomRole`. Eine Rolle, mit der Workflows laufen, wird nur damit gelöscht |
| `--workflows-run-as-custom-role-id <id>` | Nein | Nur benutzerdefinierte Rollen: mit `--workflows-run-as CustomRole` die andere benutzerdefinierte Rolle, mit der sie laufen |

### `oneuptime <resource> count`

Zählt Datensätze und gibt die Zahl aus.

```bash
oneuptime <resource> count [--query <json>]
```

| Option | Erforderlich | Was es ist |
| --- | --- | --- |
| `--query <json>` | Nein | Ein Filter, als JSON. Ohne ihn jeder Datensatz, den der Schlüssel lesen darf |

### `oneuptime <resource> count-by-group`

Zählt Datensätze nach den Werten von einem bis drei Feldern und gibt für jeden Wert eine Zeile mit seiner Anzahl aus, die größten zuerst, bis zu 1.000 Zeilen.

```bash
oneuptime <resource> count-by-group --group-by <fields> [--query <json>]
```

| Option | Erforderlich | Was es ist |
| --- | --- | --- |
| `--group-by <fields>` | Ja | Ein bis drei Felder, durch Kommas getrennt, etwa `currentIncidentStateId`. `oneuptime <resource> count-by-group --help` listet die Felder auf, nach denen eine Ressource gruppiert |
| `--query <json>` | Nein | Ein Filter, als JSON. Ohne ihn jeder Datensatz, den der Schlüssel lesen darf |

### `oneuptime <resource> fields`

Listet die Felder der Ressource auf: wozu jedes dient, seinen Typ, ob ein Erstellen es angeben muss, und das Flag, das es setzt. Es liest sie aus der CLI selbst, ohne API-Schlüssel und ohne Anfrage.

```bash
oneuptime <resource> fields
```

### `oneuptime <resource> acknowledge`

Versetzt einen Vorfall, eine Warnung oder eine Episode davon in den Bestätigt-Status Ihres Projekts, wie die Schaltfläche im Dashboard. Ein Datensatz, der schon bestätigt ist oder darüber hinaus, bleibt, wie er ist.

```bash
oneuptime <resource> acknowledge <id>
```

| Argument | Erforderlich | Was es ist |
| --- | --- | --- |
| `<id>` | Ja | Die ID des Datensatzes |

### `oneuptime <resource> resolve`

Versetzt einen Vorfall, eine Warnung oder eine Episode davon in den Gelöst-Status Ihres Projekts.

```bash
oneuptime <resource> resolve <id>
```

| Argument | Erforderlich | Was es ist |
| --- | --- | --- |
| `<id>` | Ja | Die ID des Datensatzes |

### `oneuptime <resource> start`

Versetzt ein Wartungsereignis in den Laufend-Status Ihres Projekts.

```bash
oneuptime <resource> start <id>
```

| Argument | Erforderlich | Was es ist |
| --- | --- | --- |
| `<id>` | Ja | Die ID des Ereignisses |

### `oneuptime <resource> end`

Versetzt ein Wartungsereignis in den Beendet-Status Ihres Projekts.

```bash
oneuptime <resource> end <id>
```

| Argument | Erforderlich | Was es ist |
| --- | --- | --- |
| `<id>` | Ja | Die ID des Ereignisses |

### `oneuptime <resource> add-note`

Fügt einem Vorfall, einer Warnung, einer Episode davon oder einem Wartungsereignis eine Notiz hinzu.

```bash
oneuptime <resource> add-note <id> --note <markdown> [--public]
```

| Argument oder Option | Erforderlich | Was es ist |
| --- | --- | --- |
| `<id>` | Ja | Die ID des Datensatzes |
| `--note <markdown>` | Ja | Die Notiz, in Markdown |
| `--public` | Nein | Veröffentlicht sie auf den Statusseiten des Datensatzes, wo seine Abonnenten benachrichtigt werden. Nur Vorfälle, ihre Episoden und geplante Wartungen |

### `oneuptime <resource> breakdown`

Nur `cloud-cost`. Was die Clouds in einem Zeitraum gekostet haben, aufgeschlüsselt wie **Cloud → Ausgaben → Kosten** es aufschlüsselt, mit dem Zeitraum davor neben jeder Zeile: nach Dienst, Region, Konto, Ressource, App Platforms-Umgebung, App, dem Wert eines Tags oder den Gruppen einer Kostenansicht. Es liest so, wie der Schlüssel die Kosten lesen darf. Siehe [Berichte und Exporte](/docs/telemetry/cloud-costs#berichte-und-exporte).

```bash
oneuptime <resource> breakdown [--by <dimension>] [--tag-key <key>] [--view <id>] [--period <period>] [--start-date <date>] [--end-date <date>] [--account <id...>] [--currency <code>] [--basis <basis>] [--no-compare] [--csv]
```

| Option | Erforderlich | Was es ist | Standard |
| --- | --- | --- | --- |
| `--by <dimension>` | Nein | Wonach die Ausgaben aufgeschlüsselt werden: `service`, `region`, `account`, `resource`, `environment`, `app`, `tag` oder `group` | `service` |
| `--tag-key <key>` | Mit `--by tag` | Das Tag, nach dessen Werten die Ausgaben aufgeschlüsselt werden, etwa `team` | |
| `--view <id>` | Mit `--by group` | Die Kostenansicht, nach deren Gruppen die Ausgaben aufgeschlüsselt werden | |
| `--period <period>` | Nein | Die zu lesenden Tage: `this-month`, `last-month`, `last-week` oder `last-30-days`, nach dem UTC-Kalender | `this-month` |
| `--start-date <date>` | Nein | Der erste Tag, etwa `2026-11-01`, anstelle von `--period` | |
| `--end-date <date>` | Nein | Der letzte Tag, etwa `2026-11-30`, mit `--start-date` | |
| `--account <id...>` | Nein | Nur die Kosten dieses Cloud-Kontos; für mehrere wiederholen | Alle Konten |
| `--currency <code>` | Nein | Die Währung, etwa `USD` | Die, in der die meisten Ihrer Konten abgerechnet werden |
| `--basis <basis>` | Nein | Die Kostenbasis: `billed`, `amortized` oder `net` | Die des Projekts |
| `--no-compare` | Nein | Lässt den Zeitraum davor weg | |
| `--csv` | Nein | Gibt die CSV aus, die **CSV herunterladen** auf der Seite Kosten liefert | |

### `oneuptime <resource> export`

Nur `cloud-cost`. Alle Kosten eines Zeitraums als FOCUS-1.2-Datei, für Finanzwerkzeuge, die FOCUS lesen. Höchstens 93 Tage auf einmal. Siehe [FOCUS](/docs/telemetry/cloud-costs#focus).

```bash
oneuptime <resource> export [--period <period>] [--start-date <date>] [--end-date <date>] [--account <id...>] [--file <path>]
```

| Option | Erforderlich | Was es ist | Standard |
| --- | --- | --- | --- |
| `--period <period>` | Nein | Die zu exportierenden Tage: `this-month`, `last-month`, `last-week` oder `last-30-days` | `last-month` |
| `--start-date <date>` | Nein | Der erste Tag, etwa `2026-10-01`, anstelle von `--period` | |
| `--end-date <date>` | Nein | Der letzte Tag, etwa `2026-12-31`, mit `--start-date` | |
| `--account <id...>` | Nein | Nur die Kosten dieses Cloud-Kontos; für mehrere wiederholen | Alle Konten |
| `--file <path>` | Nein | Schreibt die Datei hierhin | Standardausgabe |

### Ressourcen

Jede Ressource der OneUptime-API ist ein Befehl, mit den Operationen, die die API für sie annimmt, `fields` und den Aktionen der Datensätze, die welche haben:

{{CLI_RESOURCE_COMMANDS}}

Die CLI erscheint mit OneUptime, daher listet `oneuptime resources` die Befehle der Version auf, die Sie installiert haben.

### API-Anfragen

Jede Operation ist eine Anfrage an die API, mit dem Schlüssel im Header `APIKey`. `<path>` ist der API-Pfad der Ressource, aus `oneuptime resources`: `/incident` für `incident`, `/on-call-duty-policy` für `on-call-policy`.

| Operation | Anfrage | Body |
| --- | --- | --- |
| `list` | `POST /api/<path>/get-list` | `query`, `select`, `skip`, `limit` und `sort` |
| `get` | `POST /api/<path>/<id>/get-item` | `select` |
| `create` | `POST /api/<path>` | `{"data": ...}` |
| `update` | `PUT /api/<path>/<id>/` | `{"data": ...}` |
| `delete` | `DELETE /api/<path>/<id>/` | Keiner, oder `miscDataProps` mit `--workflows-run-as` |
| `count` | `POST /api/<path>/count` | `query` |
| `count-by-group` | `POST /api/<path>/count-by-group` | `query` und `groupBy` |

Eine Aktion liest die Status Ihres Projekts und den Datensatz und erstellt dann eine Zeile im Statusverlauf des Datensatzes, wie die Schaltfläche im Dashboard: `acknowledge` bei einem Vorfall erstellt eine `incident-state-timeline`. `add-note` erstellt eine `incident-internal-note`, oder mit `--public` eine `incident-public-note`. Ein E-Mail-Flag listet zuerst die Teammitglieder des Projekts mit dieser Adresse auf. Lehnt OneUptime ein Feld ab, das der Schlüssel nicht lesen darf, fragt eine Liste oder ein Lesen ohne es erneut.

## Weitere Befehle

### `oneuptime deploy`

Zeichnet einen Deploy oder eine andere Änderung aus einer Pipeline auf: Sie wird in die Diagramme des Dienstes eingezeichnet und von OneUptime AI gelesen, wenn es einen Vorfall untersucht. Der Befehl schreibt mit einem Telemetrie-Ingestion-Schlüssel, nicht mit einem API-Schlüssel. Siehe [Deploys und Änderungen](/docs/telemetry/change-events).

```bash
oneuptime deploy [--service <name>] [--service-version <version>] [--previous-version <version>] [--commit <sha>] [--repository <url>] [--branch <name>] [--pull-request <number>] [--environment <name>] [--title <title>] [--description <text>] [--type <type>] [--time <time>] [--attribute <key=value...>] [--ingestion-key <key>]
```

| Option | Erforderlich | Was es ist | Standard |
| --- | --- | --- | --- |
| `--service <name>` | Nein | Der Dienst, der deployt wurde | Eine Änderung für das ganze Projekt |
| `--service-version <version>` | Nein | Die deployte Version | |
| `--previous-version <version>` | Nein | Die Version, die sie ersetzt hat | |
| `--commit <sha>` | Nein | Der deployte Commit | |
| `--repository <url>` | Nein | Das Repository, in dem der Commit liegt | |
| `--branch <name>` | Nein | Der deployte Branch | |
| `--pull-request <number>` | Nein | Der deployte Pull Request | |
| `--environment <name>` | Nein | Die Umgebung, in die deployt wurde | |
| `--title <title>` | Nein | Der Titel der Änderung; eine andere Art als ein Deploy braucht einen | `Deploy <version>` |
| `--description <text>` | Nein | Details der Änderung | |
| `--type <type>` | Nein | Die Art der Änderung, etwa `config-change` oder `rollback` | `deployment` |
| `--time <time>` | Nein | Wann sie geschah, etwa `2026-10-19T10:00:00Z` | Jetzt |
| `--attribute <key=value...>` | Nein | Weitere Attribute, als `key=value`, eines oder mehrere | |
| `--ingestion-key <key>` | Nein | Ein Telemetrie-Ingestion-Schlüssel des Projekts | `ONEUPTIME_TELEMETRY_INGESTION_KEY` |

### `oneuptime dbt upload`

Sendet die Artefakte eines dbt-Projekts nach einem Build, aus einer CI oder einem dbt-Cloud-Job, an Data Observability. Seine Modelle erscheinen mit ihrer Datenherkunft an den Tabellen, die sie erstellen, seine Tests erscheinen neben den Prüfungen von OneUptime und können Warnungen auslösen, und jeder Build ist eine Ausführung der Pipeline des Projekts. Der Befehl liest `manifest.json` und `run_results.json` aus dem Zielordner von dbt, sendet nur, was Data Observability davon liest, und schreibt mit einem Telemetrie-Ingestion-Schlüssel, nicht mit einem API-Schlüssel. Die Seite Dokumentation von Data Observability in Ihrem Dashboard zeigt den Befehl in einem CI-Job.

```bash
oneuptime dbt upload [--target-path <dir>] [--manifest <file>] [--run-results <file>] [--project <name>] [--ingestion-key <key>]
```

| Option | Erforderlich | Was es ist | Standard |
| --- | --- | --- | --- |
| `--target-path <dir>` | Nein | Der Ordner, in den dbt seine Artefakte geschrieben hat | `target` |
| `--manifest <file>` | Nein | Das zu sendende Manifest | `manifest.json` im Zielordner |
| `--run-results <file>` | Nein | Die zu sendenden Ausführungsergebnisse | `run_results.json` im Zielordner |
| `--project <name>` | Nein | Der Name des dbt-Projekts, nur nötig, wenn kein Manifest gesendet wird | Das Projekt des Manifests |
| `--ingestion-key <key>` | Nein | Ein Telemetrie-Ingestion-Schlüssel des Projekts | `ONEUPTIME_TELEMETRY_INGESTION_KEY` |

### `oneuptime dsym upload`

Sendet die dSYMs einer iOS-App nach einem Build, aus einer CI oder einer Build-Phase von Xcode, damit die Frames ihrer Abstürze und Hänger in **Ausnahmen** nach ihren Funktionen benannt und von einem Release zum nächsten nach ihnen gruppiert werden. Der Befehl liest jedes dSYM auf Ihrem Rechner: ein `.dSYM`-Bundle, einen Ordner davon wie den Ordner `dSYMs` eines Archivs, ein Zip davon, wie App Store Connect sie ausgibt, oder die DWARF-Datei eines dSYM. Er sendet nur die UUID, die Architektur und die Funktionsnamen jeder Binärdatei und schreibt mit einem Telemetrie-Ingestion-Schlüssel, nicht mit einem API-Schlüssel. Eine Binärdatei, aus der ihre Funktionen entfernt wurden, wird mit einer Warnung ausgelassen. Wenn OneUptime ausgelastet ist und um Geduld bittet, wartet er so lange wie verlangt, höchstens eine Minute, und sendet sie erneut; nach dem fünften Versuch schlägt er fehl. Siehe [Ihre dSYMs hochladen](/docs/rum/mobile-setup#ihre-dsyms-hochladen).

```bash
oneuptime dsym upload <paths...> [--app <name>] [--ingestion-key <key>]
```

| Option | Erforderlich | Was es ist | Standard |
| --- | --- | --- | --- |
| `--app <name>` | Nein | Die App, zu der sie gehören, angegeben als ihr `service.name` und neben ihnen gespeichert | |
| `--ingestion-key <key>` | Nein | Ein Telemetrie-Ingestion-Schlüssel des Projekts | `ONEUPTIME_TELEMETRY_INGESTION_KEY` |

### `oneuptime data-checks apply`

Bringt die Datenprüfungen des Projekts mit einer YAML-Datei in Übereinstimmung, damit sie in einem Repository liegen und wie Code geprüft werden. Ein Fehler irgendwo in der Datei wendet nichts an und beendet mit einem Fehler. Das Format der Datei steht unter [Prüfungen und Abgleiche](/docs/data-observability/checks).

```bash
oneuptime data-checks apply <file> [--dry-run] [--prune]
```

| Option | Erforderlich | Was es ist | Standard |
| --- | --- | --- | --- |
| `--dry-run` | Nein | Sagt, was sich ändern würde, und ändert nichts | Aus |
| `--prune` | Nein | Löscht Prüfungen, die ein früheres Anwenden erstellt hat und die die Datei nicht mehr nennt | Aus |

### `oneuptime whoami`

Zeigt die URL und den API-Schlüssel, die der nächste Befehl verwendet, mit maskiertem Schlüssel, und den Kontext, aus dem sie stammen. Ohne `--check` ruft es OneUptime nicht auf. Siehe [Prüfen, was die CLI verwenden wird](/docs/cli/authentication#prüfen-was-die-cli-verwenden-wird).

```bash
oneuptime whoami [--check]
```

| Option | Erforderlich | Was es ist |
| --- | --- | --- |
| `--check` | Nein | Fragt OneUptime, ob es den Schlüssel annimmt, und zeigt das Projekt des Schlüssels, die Version Ihrer OneUptime-Instanz und die der CLI |

### `oneuptime resources`

Listet jede Art von Datensatz auf, für die die CLI einen Befehl hat: ihren Befehl, Singular- und Pluralnamen, Typ und API-Pfad, und die Gesamtzahl. JSON gibt für jede `name`, `singularName`, `pluralName`, `modelType`, `apiPath`, `operations` und `actions`.

```bash
oneuptime resources [--type <type>] [--search <term>]
```

| Option | Erforderlich | Was es ist | Standard |
| --- | --- | --- | --- |
| `--type <type>` | Nein | `database` für Datensätze, `analytics` für Telemetrie | Beide |
| `--search <term>` | Nein | Filtert Ressourcen nach Befehlsname, Singular- oder Pluralname oder API-Pfad | |

### `oneuptime doctor`

Prüft CLI-Zugangsdaten, Servererreichbarkeit, Versionsabgleich zwischen CLI und Server, Authentifizierung und, mit einem Master-API-Schlüssel, was die eigenen Prüfungen des Servers gefunden haben: die Befunde, die „OneUptime-Zustand“ im Admin-Dashboard auflistet, aus `/api/admin/health/doctor`.

```bash
oneuptime doctor [--json]
oneuptime doctor --compose [folder] [--logs] [--since <duration>] [--reference <reference>] [--all] [--fix] [--yes] [--bundle]
oneuptime doctor --kubernetes [-n <namespace>] [-r <release>] [--kube-context <context>] [--logs] [--since <duration>] [--component <component>] [--all]
```

Die Prüfung `server-health` schlägt fehl, wenn der Server einen Befund zum Beheben auflistet, etwa dass PostgreSQL nicht antwortet, und der Befehl endet dann mit dem Code 1. Sie warnt, wenn ein Befund nur einen Blick wert ist oder eine der Prüfungen des Servers nicht laufen konnte, und sie gilt nur dann als bestanden, wenn der Server nichts Falsches gefunden hat. Jeder Befund wird unter der Prüfung mit seiner Lösung ausgegeben. Mit jedem anderen API-Schlüssel wird die Prüfung übersprungen.

Mit `--json` hat die Prüfung `server-health` eine Liste `findings`, jeder Eintrag mit der stabilen `id` des Servers (etwa `postgres` oder `setup-email`), `level` (`fix` oder `warn`), `title`, `sentence`, `fix` und `link` (die Seite des Admin-Dashboards oder die Anleitung, wo er behoben wird), sowie eine Liste `unchecked` der Prüfungen, die nicht laufen konnten, jede mit `check`, `title` und `sentence`.

Mit `--compose` oder `--kubernetes` prüft er eine Installation selbst, ohne API-Schlüssel. `--compose` führt die Prüfungen von `npm run doctor` in dem Ordner aus, in dem OneUptime mit Docker Compose installiert wurde, dem angegebenen oder dem aktuellen: die eigenen Prüfungen dieses Ordners, also immer die des dort installierten Releases. Er führt sie mit dem `node` aus Ihrem `PATH` aus, wie `npm run doctor` es tut. `--kubernetes` prüft das Helm-Release, das `kubectl` erreicht, auf jedem Rechner mit `kubectl`, Windows eingeschlossen, ohne bash, jq oder curl: jeden Pod und warum einer nicht startet oder immer wieder neu startet, die Nodes, auf denen sie laufen, den Migrations-Job eines Upgrades, die PersistentVolumeClaims, das Autoscaling, was das Chart in Ihren Werten gefunden hat, was OneUptime an sich selbst für falsch hält, im App-Pod erfragt, und ob die Adresse, die Personen öffnen, dieses OneUptime von Ihrem Rechner aus mit einem Zertifikat erreicht, dem er vertraut. `--context` nennt dort den kubectl-Kontext, wie `--kube-context`. `diagnose.sh` prüft weiterhin die Datenbanken aus ihren Pods heraus, die Ressourcennutzung und den Ingress und schreibt das Support-Paket.

Beide geben aus, was sie gefunden haben, das Schlimmste zuerst, jeden Befund mit seiner Behebung, unter den IDs, die `npm run doctor` und `diagnose.sh` ihnen geben, und was OneUptime an sich selbst für falsch hält, in denselben Worten. Mit `--json` geben beide den Lauf als ein JSON-Dokument einer einzigen Form aus, der, die `Scripts/Install/DoctorReport.schema.json` beschreibt, dessen `tool` `npm-run-doctor` für `--compose` und `oneuptime-doctor` für `--kubernetes` ist. Mit `-q` geben sie nichts aus, wenn alles in Ordnung ist, und sonst nur, was Aufmerksamkeit braucht. Beide enden mit `0`, wenn nichts zu beheben ist, und mit `1`, wenn etwas zu beheben ist. `--compose` endet nur dann mit `2`, wenn der Doctor selbst nicht laufen oder nicht zu Ende kommen konnte, wie `npm run doctor`: bei einer Option, die er nicht annimmt, einem Ordner, in dem kein OneUptime installiert ist, einem Support-Paket, das er nicht schreiben konnte, oder einem eigenen Fehler. Eine Prüfung von OneUptime selbst, die nicht laufen konnte, wird dort aufgeführt und ändert den Code nicht. `--kubernetes` endet mit `2`, wenn nichts zu beheben ist, aber eine Prüfung nicht laufen konnte oder gar keine, wie `diagnose.sh`: Er hat eine Option bekommen, die er nicht annimmt, es gibt kein `kubectl`, der Cluster ist nicht erreichbar, er kann nicht erkennen, in welchem Namespace OneUptime läuft, Kubernetes hat eine Berechtigung nicht erteilt, die eine Prüfung braucht, `kubectl` konnte nicht lesen, was eine Prüfung braucht, `--component` nennt eine Komponente, die OneUptime nicht ausführt, oder eine Prüfung von OneUptime selbst konnte nicht laufen.

| Option | Erforderlich | Was es ist | Standard |
| --- | --- | --- | --- |
| `--compose [folder]` | Nein | Das mit Docker Compose in diesem Ordner installierte OneUptime prüfen, mit den Prüfungen von `npm run doctor` | Der aktuelle Ordner |
| `--kubernetes` | Nein | Das Helm-Release von OneUptime prüfen, das `kubectl` erreicht | |
| `-n, --namespace <namespace>` | Nein | Mit `--kubernetes`: der Namespace, in dem OneUptime läuft | Der Namespace der Pods mit dem Label `appname=oneuptime` |
| `-r, --release <release>` | Nein | Mit `--kubernetes`: das Helm-Release | Aus den Labels des App-Pods gelesen |
| `--kube-context <context>` | Nein | Mit `--kubernetes`: der zu verwendende kubectl-Kontext | Der aktuelle Kontext |
| `--component <component>` | Nein | Mit `--kubernetes`: nur die Logs dieser Komponente lesen, etwa `app` oder `nginx` | Jede Komponente |
| `--all` | Nein | Auch die bestandenen Prüfungen auflisten | |
| `--logs` | Nein | Die Fehler zeigen, die jede Komponente protokolliert hat | |
| `--since <duration>` | Nein | Mit `--logs`: wie weit zurück gelesen wird, etwa `30m`, `6h` oder `2d` | `1h` |
| `--reference <reference>` | Nein | Mit `--compose`: die Logzeilen zeigen, die die Referenz nennen, die eine Fehlermeldung angab | |
| `--fix` | Nein | Mit `--compose`: jede Behebung anbieten, die er vornehmen kann, und sie vornehmen, wenn Sie mit Ja antworten | |
| `--yes` | Nein | Mit `--fix`: jede angebotene Behebung ohne Nachfrage vornehmen | |
| `--bundle` | Nein | Mit `--compose`: außerdem ein Archiv schreiben, das Sie einer Supportanfrage anhängen. Auf Kubernetes schreibt es `diagnose.sh --bundle` | |

### `oneuptime logs`

Fragt Anwendungsprotokolle ab und verfolgt sie live mit Filtern für Dienst, Schweregrad, Zeitraum und Textsuche.

```bash
oneuptime logs [--service <name>] [--severity <level>] [--since <duration>] [--search <text>] [--limit <n>] [-f, --follow] [--interval <seconds>]
```

| Option | Erforderlich | Was es ist | Standard |
| --- | --- | --- | --- |
| `--service <name>` | Nein | Nach Dienstname oder UUID filtern | |
| `--severity <level>` | Nein | Nach Schweregrad filtern: `Trace`, `Debug`, `Information`, `Warning`, `Error` oder `Fatal` | |
| `--since <duration>` | Nein | Relative Zeitspanne wie `15m`, `1h`, `24h`, `7d` oder ein ISO-Zeitstempel | `1h` |
| `--search <text>` | Nein | Protokolleinträge filtern, deren Text diesen Ausdruck enthält | |
| `--limit <n>` | Nein | Maximale Anzahl von Protokolleinträgen pro Abfrage | `50` |
| `-f, --follow` | Nein | Weiterhin nach neuen Protokollen abfragen bis zum Abbruch | |
| `--interval <seconds>` | Nein | Abfrageintervall in Sekunden, wenn `--follow` aktiviert ist. Nach jeder Abfrage ohne neue Protokolle verdoppelt sich die Wartezeit, bis zu 30 Sekunden, und kehrt zu diesem Intervall zurück, sobald neue Protokolle eintreffen | `2` |

### `oneuptime completion`

Erzeugt ein Shell-Vervollständigungsskript für `bash`, `zsh`, `fish` oder `powershell`. Das Skript vervollständigt die Befehle, die Unterbefehle einer Ressource, die Flags jedes Befehls, die Formate, die `-o` annimmt, und die Shells. Nach `--context`, `context use` und `context delete` bietet es die Kontexte an, die in `~/.oneuptime/config.json` gespeichert sind. Es liest sie bei jedem Vervollständigen mit `jq`, oder mit `node`, wo es kein `jq` gibt, sodass auch ein Kontext angeboten wird, der nach dem Laden des Skripts gespeichert wurde.

```bash
oneuptime completion <shell>
```

| Argument | Erforderlich | Was es ist |
| --- | --- | --- |
| `<shell>` | Ja | Ziel-Shell: `bash`, `zsh`, `fish` oder `powershell` |

Laden Sie das Skript in der Startdatei Ihrer Shell:

| Shell | Hinzuzufügende Zeile |
| --- | --- |
| bash (`~/.bashrc`) | `eval "$(oneuptime completion bash)"` |
| zsh (`~/.zshrc`) | `eval "$(oneuptime completion zsh)"` |
| fish (`~/.config/fish/config.fish`) | `oneuptime completion fish \| source` |
| PowerShell (`$PROFILE`) | `oneuptime completion powershell \| Out-String \| Invoke-Expression` |

### `oneuptime version`

Gibt die Version der CLI aus, wie `oneuptime --version`.

```bash
oneuptime version
```

### `oneuptime help`

Zeigt die Hilfe der CLI oder eines Befehls.

```bash
oneuptime help [command]
```

## Umgebungsvariablen

| Variable | Was sie tut |
| --- | --- |
| `ONEUPTIME_API_KEY` | Der API-Schlüssel, wenn kein Flag `--api-key` einen angibt |
| `ONEUPTIME_URL` | Die Adresse Ihrer OneUptime-Instanz, wenn kein Flag `--url` eine angibt |
| `ONEUPTIME_TELEMETRY_INGESTION_KEY` | Der Telemetrie-Ingestion-Schlüssel, mit dem `oneuptime deploy`, `oneuptime dbt upload` und `oneuptime dsym upload` schreiben, wenn kein Flag `--ingestion-key` einen angibt |
| `NO_COLOR` | Auf einen beliebigen Wert gesetzt, schaltet sie Farben aus |

## Dateien

| Datei | Was sie enthält |
| --- | --- |
| `~/.oneuptime/config.json` | Die gespeicherten Kontexte, ihre API-Schlüssel und den aktuellen Kontext |

## Exit-Codes

| Code | Bedeutung |
| --- | --- |
| `0` | Es hat geklappt |
| `1` | Es ist fehlgeschlagen: OneUptime hat die Anfrage abgelehnt, oder der Befehl war falsch |
| `2` | Kein verwendbarer API-Schlüssel: keiner gefunden, ungültig oder unter seinem Tarif |
| `3` | Nicht gefunden: OneUptime hat mit `404` geantwortet |

Beispiele finden Sie unter [Exit-Codes](/docs/cli/scripting#exit-codes).

## Nächste Schritte

:::cards
- [CLI – Übersicht](/docs/cli/index): Die CLI installieren und die ersten Befehle ausführen.
- [Ressourcenoperationen](/docs/cli/resource-operations): Beispiele für jede Operation.
- [Skripting & CI/CD](/docs/cli/scripting): Die CLI in Skripten und Pipelines.
:::
