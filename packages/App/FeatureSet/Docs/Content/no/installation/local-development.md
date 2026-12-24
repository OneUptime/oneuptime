# Lokal utvikling

Kjør OneUptime fra kildekoden på din egen datamaskin for å jobbe med det. Utviklingsstakken bygger hver tjeneste fra din utsjekk. For å se en endring bygger du imaget til tjenesten den hører til, på nytt.

Vil du heller kjøre en utgitt versjon, bruker du [Docker Compose](/docs/installation/docker-compose).

## Slik fungerer utviklingsstakken

`npm run dev` forbereder utsjekken din og starter deretter stakken som er definert i `Scripts/Dev/docker-compose.dev.yml`:

```mermaid title="Hva npm run dev gjør"
flowchart TB
    Dev["npm run dev"] --> Mode["Sett config.env til utvikling"]
    Mode --> Prep["Forbered verktøy og Dockerfiles"]
    Prep --> Build["Bygg images som mangler"]
    Build --> Run["Start containerne"]
    Src["Kildekoden din"] -.->|"kopiert inn i"| Build
    Run --> Change["Etter en endring: bygg imaget på nytt"]
```

| Fase | Hva som skjer |
| --- | --- |
| Bytt til utvikling | Setter `ENVIRONMENT=development` i `config.env`. |
| Forbered | Ber om sudo-passordet ditt, installerer verktøy som mangler (Git, curl, Node.js, Docker, gomplate, ts-node), kjører `git pull` på den gjeldende branchen din, legger til nye innstillinger fra `config.example.env` i `config.env` og lager en `Dockerfile` av hver `Dockerfile.tpl`. |
| Bygg | Bygger et image fra kildekoden for hver tjeneste som ikke har et ennå. Det første bygget tar en stund. |
| Kjør | Starter containerne. Hver av dem kjører koden imaget ble bygget av. |
| Etter en endring | Ingenting lastes inn på nytt av seg selv: bygg imaget til tjenesten du endret, på nytt, slik [Jobb med koden](#jobb-med-koden) sier. |

Når repositoriets mappe `ee/` finnes, laster Appen Enterprise Edition derfra. Sett `ONEUPTIME_EDITION=community` i `config.env` for å kjøre Community Edition i stedet.

## Før du begynner

| Du trenger | Merknader |
| --- | --- |
| **Docker** | Docker Desktop på macOS og Windows, eller Docker Engine med Docker Compose v2-pluginen på Linux. |
| **Node.js 26 eller nyere, og npm** | Versjonen repositoriets `package.json` krever, og som CI bruker. |
| **Git** | For å klone repositoriet. |
| **Sudo-tilgang** | `npm run dev` ber om passordet ditt før det installerer noe. |
| **Ledige porter 80 og 443** | Stakken serverer OneUptime på `http://localhost` (port 80), og HTTPS på port 443. |

## Start utviklingsstakken

:::steps
### Klon repositoriet

```bash
git clone https://github.com/OneUptime/oneuptime.git
cd oneuptime
```

### Opprett config.env

```bash
cp config.example.env config.env
```

Eksempelverdiene fungerer som de er for utvikling. Du kan endre dem, men du trenger ikke.

### Start stakken

```bash
npm run dev
```

Den ber om sudo-passordet ditt, bygger så images og starter containerne i bakgrunnen. Følg oppstarten av Appen med `docker logs -f oneuptime-app-1`.

### Åpne OneUptime

Åpne registreringslenken som Appen skriver til loggen sin når den starter, på linjen som begynner med `Create the admin account at`, og registrer deg. Bare en lenke som inneholder oppsettstokenet i `config.env`, kan opprette den første kontoen. Den første kontoen blir master-admin, som kan åpne Admin Dashboard på `http://localhost/admin`.
:::

## Jobb med koden

Containerne kjører koden imagene deres ble bygget av, så det å lagre en fil endrer ingenting ennå. Bygg imaget endringen din hører til, på nytt, og start containeren på nytt:

| Du endret | I | Kommando |
| --- | --- | --- |
| Serveren | `rust/`, `ee/Rust/` | `npm run build --services=app && npm run dev --services=app` |
| Et dashbord eller statussidene | `packages/App/FeatureSet/`, `packages/Common/` | `npm run build --services=app && npm run dev --services=app` |
| Denne dokumentasjonen | `packages/App/FeatureSet/Docs/Content/` | `npm run build --services=app && npm run dev --services=app` |
| Hjemmesiden | `packages/Home/` | `npm run build --services=home && npm run dev --services=home` |

Kall enhver annen tjeneste det `Scripts/Dev/docker-compose.dev.yml` kaller den, for eksempel `probe-1`. Bare `test-server` tar til seg en endring når du lagrer den: kildekoden er montert i containeren.

Før du åpner en pull request, sjekker du endringen på datamaskinen din, utenfor containerne. Installer avhengighetene for det én gang: Kjør `npm install` i roten av repositoriet, for ESLint, og deretter `npm run install-modules`, som sletter og reinstallerer hver pakkes `node_modules` og tar en stund.

:::steps
### Kompiler det du har endret

Kjør kompilatoren i hver pakke du har endret, for eksempel Appen:

```bash
cd packages/App
npm run compile
```

### Lint bare filene dine

Fra roten av repositoriet linter du filene grenen din har endret, og retter det ESLint kan rette:

```bash
npm run fix-lint:changed
```

Det tar hver fil som skiller seg fra `origin/main`, committet eller ikke, og kjører ESLint én gang for hvert TypeScript-prosjekt de hører til: Én enkelt `npx eslint` over filene i flere pakker går tom for minne. Oppgi andre filer etter `--` for å linte dem på samme måte:

```bash
node Scripts/Lint/LintByProject.js --fix -- packages/App/path/to/File.ts
```

Unngå `npm run lint` og `npm run fix-lint`: De linter hele repositoriet.

### Kjør testene som dekker endringen din

Fra pakken kjører du testfilene som betyr noe, i stedet for hele suiten:

```bash
cd packages/App
npx jest Tests/path/to/YourChange.test.ts
```
:::

### Bygg Rust-serveren

Serveren er skrevet i Rust: cratene ligger i `rust/`, og Enterprise Editions i `ee/Rust/`. Utviklingsstakken bygger den fra din utsjekk i en Linux-container (`rust/Dockerfile.app`), også på macOS.

Bruk Linux for å bygge den med `cargo` utenfor containerne. På Debian eller Ubuntu installerer du `build-essential`, `pkg-config` og `libssl-dev`, og Rust med rustup, som henter versjonen fra `rust/rust-toolchain.toml`. På macOS kjører du `cargo` i en Linux-VM eller en Linux-container: `cargo build` direkte på macOS fungerer ikke ennå ([#14564](https://github.com/OneUptime/oneuptime/issues/14564)).

```bash
cd rust
cargo build -p oneuptime
```

### Databasemigreringer

[Database migrations](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/Docs/migrations/README.md) i repositoriet sier hvordan du skriver en, og hva utgivelsen før den trenger for å fortsette å virke. Kort sagt:

| Database | Slik legger du til en migrering |
| --- | --- |
| PostgreSQL | Kjør `cargo run --bin oneuptime -- generate schema-unpack` i `rust/`, og endre skjemaet den skriver ut. Ta det inn igjen med `generate schema-pack`, og kjør deretter `generate all`, begge på samme måte. Skriv setningene i `rust/crates/ou-db-pg/migrations/<timestamp>-<Name>.sql`, og før opp filen i `rust_schema_migrations()` i `rust/crates/ou-db-pg/src/release.rs`: Den kjører ikke før den står der. |
| ClickHouse | Legg til en oppføring i `BUILTIN_CLICKHOUSE_MIGRATIONS` i `rust/crates/ou-db-ch/src/schema.rs`, etter mønster av de eksisterende. |

## Referanse

### Kommandoer

Kjør disse fra roten av repositoriet.

| Oppgave | Kommando |
| --- | --- |
| Start stakken, eller ta i bruk endringer i `config.env` | `npm run dev` |
| Se en endring i én tjeneste, for eksempel `app` | `npm run build --services=app && npm run dev --services=app` |
| Bygg alle images på nytt etter en endring i avhengigheter | `npm run build`, deretter `npm run dev` |
| Bygg images på nytt fra bunnen av | `npm run force-build-dev`, deretter `npm run dev` |
| Vis containerne som kjører | `docker ps` |
| Følg loggene til én tjeneste | `docker logs -f oneuptime-app-1` |
| Stopp stakken og fjern containerne | `npm run down` |

`npm run down` beholder dataene dine: Volumene til PostgreSQL og ClickHouse overlever.

### Porter

Utviklingsstakken publiserer datalagrene, slik at du kan koble til dem med dine egne verktøy. Passordene står i `config.env`.

| Tjeneste | Adresse | Logg inn med |
| --- | --- | --- |
| OneUptime | `http://localhost` | Kontoen du opprettet |
| PostgreSQL | `localhost:5400` | Bruker `postgres`, database `oneuptimedb`, passord `DATABASE_PASSWORD` |
| ClickHouse | `localhost:8189` (HTTP), `localhost:9034` (native) | Bruker `default`, database `oneuptime`, passord `CLICKHOUSE_PASSWORD` |
| Valkey | `localhost:6310` | Passord `VALKEY_PASSWORD` |

## Feilsøking

:::details npm run dev stopper ved git pull
`npm run dev` kjører `git pull` på den gjeldende branchen din før det bygger. Git nekter på en branch uten upstream, eller når pull ville overskrive endringene dine som ikke er committet. Sett branchens upstream (for eksempel ved å pushe den med `git push -u origin <branch>`), eller commit arbeidet ditt, og kjør så `npm run dev` igjen.
:::

:::details npm run dev stopper mens det installerer et verktøy
Installer verktøyet selv, for eksempel gomplate eller ts-node, og kjør `npm run dev` igjen: Det hopper over alle verktøy som allerede er installert.
:::

:::details En tjeneste feiler etter at du endret avhengighetene
Images inneholder fortsatt de gamle avhengighetene. Bygg dem på nytt med `npm run build`, og start så stakken igjen med `npm run dev`. Holder ikke det, bygger du fra bunnen av med `npm run force-build-dev`.
:::

:::details Port 80 eller 443 er allerede i bruk
Et annet program på datamaskinen din, ofte en lokal webserver, bruker porten. Stopp det, og kjør så `npm run dev` igjen.
:::

## Neste steg

:::cards
- [Selvdriftet arkitektur](/docs/self-hosted/architecture): Hvordan tjenestene du nettopp startet henger sammen.
- [Docker Compose](/docs/installation/docker-compose): Kjør en utgitt versjon på en server.
- [API-referanse](/docs/api-reference/api-reference): Kall API-et til den lokale instansen din.
:::
