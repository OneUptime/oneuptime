# Lokale Entwicklung

Führen Sie OneUptime aus dem Quellcode auf Ihrem eigenen Rechner aus, um daran zu arbeiten. Der Entwicklungs-Stack baut jeden Dienst aus Ihrem Checkout. Um eine Änderung zu sehen, bauen Sie das Image des Dienstes, zu dem sie gehört, noch einmal.

Um stattdessen eine veröffentlichte Version auszuführen, verwenden Sie [Docker Compose](/docs/installation/docker-compose).

## So funktioniert der Entwicklungs-Stack

`npm run dev` bereitet Ihren Checkout vor und startet dann den in `Scripts/Dev/docker-compose.dev.yml` definierten Stack:

```mermaid title="Was npm run dev tut"
flowchart TB
    Dev["npm run dev"] --> Mode["config.env auf Entwicklung umstellen"]
    Mode --> Prep["Werkzeuge und Dockerfiles vorbereiten"]
    Prep --> Build["Die fehlenden Images bauen"]
    Build --> Run["Die Container starten"]
    Src["Ihr Quellcode"] -.->|"kopiert in"| Build
    Run --> Change["Nach einer Änderung ihr Image neu bauen"]
```

| Phase | Was passiert |
| --- | --- |
| Auf Entwicklung umstellen | Setzt `ENVIRONMENT=development` in `config.env`. |
| Vorbereiten | Fragt nach Ihrem sudo-Passwort, installiert fehlende Werkzeuge (Git, curl, Node.js, Docker, gomplate, ts-node), führt `git pull` auf Ihrem aktuellen Branch aus, übernimmt neue Einstellungen aus `config.example.env` in `config.env` und rendert jede `Dockerfile.tpl` zu einem `Dockerfile`. |
| Bauen | Baut aus dem Quellcode ein Image für jeden Dienst, der noch keines hat. Der erste Build dauert eine Weile. |
| Ausführen | Startet die Container. Jeder führt den Code aus, aus dem sein Image gebaut wurde. |
| Nach einer Änderung | Nichts lädt von selbst neu: Bauen Sie das Image des geänderten Dienstes noch einmal, wie [Am Code arbeiten](#am-code-arbeiten) beschreibt. |

Wenn der Ordner `ee/` des Repositorys vorhanden ist, lädt die App daraus die Enterprise Edition. Setzen Sie `ONEUPTIME_EDITION=community` in `config.env`, um stattdessen die Community Edition auszuführen.

## Bevor Sie beginnen

| Sie brauchen | Hinweise |
| --- | --- |
| **Docker** | Docker Desktop unter macOS und Windows oder Docker Engine mit dem Docker-Compose-v2-Plugin unter Linux. |
| **Node.js 26 oder neuer und npm** | Die Version, die die `package.json` des Repositorys verlangt und die auch die CI verwendet. |
| **Git** | Zum Klonen des Repositorys. |
| **sudo-Zugriff** | `npm run dev` fragt nach Ihrem Passwort, bevor es etwas installiert. |
| **Freie Ports 80 und 443** | Der Stack stellt OneUptime unter `http://localhost` (Port 80) bereit und HTTPS auf Port 443. |

## Den Entwicklungs-Stack starten

:::steps
### Das Repository klonen

```bash
git clone https://github.com/OneUptime/oneuptime.git
cd oneuptime
```

### config.env anlegen

```bash
cp config.example.env config.env
```

Die Beispielwerte funktionieren für die Entwicklung unverändert. Sie können sie ändern, müssen es aber nicht.

### Den Stack starten

```bash
npm run dev
```

Es fragt nach Ihrem sudo-Passwort, baut dann die Images und startet die Container im Hintergrund. Den Start der App verfolgen Sie mit `docker logs -f oneuptime-app-1`.

### OneUptime öffnen

Öffnen Sie den Registrierungslink, den die App beim Start in ihr Log schreibt, in der Zeile, die mit `Create the admin account at` beginnt, und registrieren Sie sich. Nur ein Link, der das Einrichtungstoken aus `config.env` enthält, kann das erste Konto anlegen. Das erste Konto wird zum Master-Admin, der das Admin Dashboard unter `http://localhost/admin` öffnen kann.
:::

## Am Code arbeiten

Die Container führen den Code aus, aus dem ihre Images gebaut wurden, daher ändert das Speichern einer Datei noch nichts. Bauen Sie das Image, zu dem Ihre Änderung gehört, noch einmal, und starten Sie seinen Container neu:

| Sie haben geändert | In | Befehl |
| --- | --- | --- |
| Den Server | `rust/`, `ee/Rust/` | `npm run build --services=app && npm run dev --services=app` |
| Ein Dashboard oder die Statusseiten | `packages/App/FeatureSet/`, `packages/Common/` | `npm run build --services=app && npm run dev --services=app` |
| Diese Dokumentation | `packages/App/FeatureSet/Docs/Content/` | `npm run build --services=app && npm run dev --services=app` |
| Die Homepage | `packages/Home/` | `npm run build --services=home && npm run dev --services=home` |

Nennen Sie jeden anderen Dienst so, wie `Scripts/Dev/docker-compose.dev.yml` ihn nennt, etwa `probe-1`. Nur `test-server` übernimmt eine Änderung beim Speichern: Sein Quellcode ist in seinen Container eingebunden.

Prüfen Sie Ihre Änderung auf Ihrem Rechner außerhalb der Container, bevor Sie einen Pull Request öffnen. Installieren Sie dafür einmalig die Abhängigkeiten: Führen Sie `npm install` im Stammverzeichnis des Repositorys aus, für ESLint, und dann `npm run install-modules`, das die `node_modules` jedes Pakets löscht und neu installiert und eine Weile dauert.

:::steps
### Kompilieren, was Sie geändert haben

Führen Sie den Compiler in jedem geänderten Paket aus, zum Beispiel in der App:

```bash
cd packages/App
npm run compile
```

### Nur Ihre Dateien linten

Linten Sie vom Stammverzeichnis des Repositorys aus die Dateien, die Ihr Branch geändert hat, und beheben Sie, was ESLint beheben kann:

```bash
npm run fix-lint:changed
```

Das nimmt jede Datei, die sich von `origin/main` unterscheidet, ob committet oder nicht, und führt ESLint einmal für jedes TypeScript-Projekt aus, zu dem sie gehören: Einem einzigen `npx eslint` über die Dateien mehrerer Pakete geht der Speicher aus. Um andere Dateien auf dieselbe Weise zu linten, geben Sie sie nach `--` an:

```bash
node Scripts/Lint/LintByProject.js --fix -- packages/App/path/to/File.ts
```

Vermeiden Sie `npm run lint` und `npm run fix-lint`: Sie linten das gesamte Repository.

### Die Tests ausführen, die Ihre Änderung abdecken

Führen Sie im Paket die relevanten Testdateien aus statt der ganzen Suite:

```bash
cd packages/App
npx jest Tests/path/to/YourChange.test.ts
```
:::

### Den Rust-Server bauen

Der Server ist in Rust geschrieben: Seine Crates liegen in `rust/`, die der Enterprise Edition in `ee/Rust/`. Der Entwicklungs-Stack baut ihn aus Ihrem Checkout in einem Linux-Container (`rust/Dockerfile.app`), auch unter macOS.

Um ihn außerhalb der Container mit `cargo` zu bauen, verwenden Sie Linux. Installieren Sie unter Debian oder Ubuntu `build-essential`, `pkg-config` und `libssl-dev` sowie Rust mit rustup, das die Version aus `rust/rust-toolchain.toml` übernimmt. Führen Sie `cargo` unter macOS in einer Linux-VM oder einem Linux-Container aus: Ein nativer `cargo build` unter macOS funktioniert noch nicht ([#14564](https://github.com/OneUptime/oneuptime/issues/14564)).

```bash
cd rust
cargo build -p oneuptime
```

### Datenbankmigrationen

[Database migrations](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/Docs/migrations/README.md) im Repository beschreibt, wie Sie eine schreiben und was das Release davor braucht, um weiter zu laufen. Kurz gesagt:

| Datenbank | So fügen Sie eine Migration hinzu |
| --- | --- |
| PostgreSQL | Führen Sie in `rust/` `cargo run --bin oneuptime -- generate schema-unpack` aus, und ändern Sie das Schema, das der Befehl ausgibt. Nehmen Sie es mit `generate schema-pack` zurück, und führen Sie dann `generate all` aus, beide auf dieselbe Weise. Schreiben Sie die Anweisungen in `rust/crates/ou-db-pg/migrations/<timestamp>-<Name>.sql`, und führen Sie die Datei in `rust_schema_migrations()` in `rust/crates/ou-db-pg/src/release.rs` auf: Sie läuft erst, wenn sie dort aufgeführt ist. |
| ClickHouse | Fügen Sie `BUILTIN_CLICKHOUSE_MIGRATIONS` in `rust/crates/ou-db-ch/src/schema.rs` einen Eintrag hinzu, nach dem Vorbild der vorhandenen. |

## Referenz

### Befehle

Führen Sie diese im Stammverzeichnis des Repositorys aus.

| Aufgabe | Befehl |
| --- | --- |
| Den Stack starten oder Änderungen an `config.env` anwenden | `npm run dev` |
| Eine Änderung an einem Dienst sehen, etwa an `app` | `npm run build --services=app && npm run dev --services=app` |
| Alle Images neu bauen, nach einer Änderung der Abhängigkeiten | `npm run build`, dann `npm run dev` |
| Die Images von Grund auf neu bauen | `npm run force-build-dev`, dann `npm run dev` |
| Die laufenden Container auflisten | `docker ps` |
| Die Logs eines Dienstes verfolgen | `docker logs -f oneuptime-app-1` |
| Den Stack stoppen und seine Container entfernen | `npm run down` |

`npm run down` behält Ihre Daten: Die PostgreSQL- und ClickHouse-Volumes bleiben erhalten.

### Ports

Der Entwicklungs-Stack veröffentlicht die Datenspeicher, sodass Sie sich mit Ihren eigenen Werkzeugen verbinden können. Die Passwörter stehen in `config.env`.

| Dienst | Adresse | Anmeldung mit |
| --- | --- | --- |
| OneUptime | `http://localhost` | Dem Konto, das Sie angelegt haben |
| PostgreSQL | `localhost:5400` | Benutzer `postgres`, Datenbank `oneuptimedb`, Passwort `DATABASE_PASSWORD` |
| ClickHouse | `localhost:8189` (HTTP), `localhost:9034` (nativ) | Benutzer `default`, Datenbank `oneuptime`, Passwort `CLICKHOUSE_PASSWORD` |
| Valkey | `localhost:6310` | Passwort `VALKEY_PASSWORD` |

## Fehlerbehebung

:::details npm run dev bleibt bei git pull stehen
`npm run dev` führt vor dem Bauen `git pull` auf Ihrem aktuellen Branch aus. Git verweigert das auf einem Branch ohne Upstream oder wenn der Pull Ihre nicht committeten Änderungen überschreiben würde. Setzen Sie den Upstream des Branches (zum Beispiel, indem Sie ihn mit `git push -u origin <branch>` pushen) oder committen Sie Ihre Arbeit und führen Sie dann `npm run dev` erneut aus.
:::

:::details npm run dev bricht beim Installieren eines Werkzeugs ab
Installieren Sie das Werkzeug selbst, zum Beispiel gomplate oder ts-node, und führen Sie `npm run dev` erneut aus: Es überspringt jedes Werkzeug, das bereits installiert ist.
:::

:::details Ein Dienst schlägt fehl, nachdem Sie seine Abhängigkeiten geändert haben
Die Images enthalten noch die alten Abhängigkeiten. Bauen Sie sie mit `npm run build` neu und starten Sie den Stack dann mit `npm run dev` erneut. Reicht das nicht, bauen Sie mit `npm run force-build-dev` von Grund auf neu.
:::

:::details Port 80 oder 443 ist bereits belegt
Ein anderes Programm auf Ihrem Rechner, oft ein lokaler Webserver, belegt den Port. Beenden Sie es und führen Sie dann `npm run dev` erneut aus.
:::

## Nächste Schritte

:::cards
- [Architektur selbst gehosteter Installationen](/docs/self-hosted/architecture): Wie die Dienste zusammenspielen, die Sie gerade gestartet haben.
- [Docker Compose](/docs/installation/docker-compose): Eine veröffentlichte Version auf einem Server ausführen.
- [API-Referenz](/docs/api-reference/api-reference): Die API Ihrer lokalen Instanz aufrufen.
:::
