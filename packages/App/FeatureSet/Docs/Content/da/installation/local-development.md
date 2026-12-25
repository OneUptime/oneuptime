# Lokal udvikling

Kør OneUptime fra kildekoden på din egen computer for at arbejde på det. Udviklingsstakken bygger hver tjeneste fra dit checkout. For at se en ændring bygger du imaget for den tjeneste, den hører til, igen.

Vil du i stedet køre en udgivet version, så brug [Docker Compose](/docs/installation/docker-compose).

## Sådan fungerer udviklingsstakken

`npm run dev` forbereder dit checkout og starter derefter stakken, der er defineret i `Scripts/Dev/docker-compose.dev.yml`:

```mermaid title="Hvad npm run dev gør"
flowchart TB
    Dev["npm run dev"] --> Mode["Skift config.env til udvikling"]
    Mode --> Prep["Forbered værktøjer og Dockerfiles"]
    Prep --> Build["Byg de images, der mangler"]
    Build --> Run["Start containerne"]
    Src["Din kildekode"] -.->|"kopieret ind i"| Build
    Run --> Change["Efter en ændring: byg dens image igen"]
```

| Fase | Hvad der sker |
| --- | --- |
| Skift til udvikling | Sætter `ENVIRONMENT=development` i `config.env`. |
| Forbered | Beder om din sudo-adgangskode, installerer manglende værktøjer (Git, curl, Node.js, Docker, gomplate, ts-node), kører `git pull` på din nuværende branch, tilføjer nye indstillinger fra `config.example.env` til `config.env` og genererer en `Dockerfile` ud fra hver `Dockerfile.tpl`. |
| Byg | Bygger et image fra kildekoden for hver tjeneste, der ikke har et endnu. Det første build tager et stykke tid. |
| Kør | Starter containerne. Hver af dem kører den kode, dens image blev bygget af. |
| Efter en ændring | Intet genindlæses af sig selv: byg imaget for den tjeneste, du ændrede, igen, som [Arbejd på koden](#arbejd-på-koden) siger. |

Når repositoryets mappe `ee/` findes, indlæser Appen Enterprise Edition derfra. Sæt `ONEUPTIME_EDITION=community` i `config.env` for i stedet at køre Community Edition.

## Før du går i gang

| Du skal bruge | Bemærkninger |
| --- | --- |
| **Docker** | Docker Desktop på macOS og Windows eller Docker Engine med Docker Compose v2-pluginet på Linux. |
| **Node.js 26 eller nyere og npm** | Den version, repositoryets `package.json` kræver, og som CI bruger. |
| **Git** | Til at klone repositoryet. |
| **Sudo-adgang** | `npm run dev` beder om din adgangskode, før det installerer noget. |
| **Port 80 og 443 ledige** | Stakken serverer OneUptime på `http://localhost` (port 80) og HTTPS på port 443. |

## Start udviklingsstakken

:::steps
### Klon repositoryet

```bash
git clone https://github.com/OneUptime/oneuptime.git
cd oneuptime
```

### Opret config.env

```bash
cp config.example.env config.env
```

Eksempelværdierne fungerer, som de er, til udvikling. Du kan ændre dem, men du behøver ikke.

### Start stakken

```bash
npm run dev
```

Den beder om din sudo-adgangskode, bygger derefter images og starter containerne i baggrunden. Følg Appens opstart med `docker logs -f oneuptime-app-1`.

### Åbn OneUptime

Åbn det tilmeldingslink, appen skriver i sin log, når den starter, på den linje, der begynder med `Create the admin account at`, og tilmeld dig. Kun et link, der indeholder opsætningstokenet fra `config.env`, kan oprette den første konto. Den første konto bliver master-admin, som kan åbne Admin Dashboard på `http://localhost/admin`.
:::

## Arbejd på koden

Containerne kører den kode, deres images blev bygget af, så det at gemme en fil ændrer intet endnu. Byg det image, din ændring hører til, igen, og start dets container på ny:

| Du ændrede | I | Kommando |
| --- | --- | --- |
| Serveren | `rust/`, `ee/Rust/` | `npm run build --services=app && npm run dev --services=app` |
| Et dashboard eller statussiderne | `packages/App/FeatureSet/`, `packages/Common/` | `npm run build --services=app && npm run dev --services=app` |
| Denne dokumentation | `packages/App/FeatureSet/Docs/Content/` | `npm run build --services=app && npm run dev --services=app` |
| Hjemmesiden | `packages/Home/` | `npm run build --services=home && npm run dev --services=home` |

Nævn enhver anden tjeneste, som `Scripts/Dev/docker-compose.dev.yml` gør det, f.eks. `probe-1`. Kun `test-server` tager en ændring til sig, når du gemmer den: dens kildekode er monteret i dens container.

Før du åbner en pull request, så tjek din ændring på din computer, uden for containerne. Installer afhængighederne til det én gang: Kør `npm install` i repositoryets rod, til ESLint, og derefter `npm run install-modules`, som sletter og geninstallerer hver pakkes `node_modules` og tager et stykke tid.

:::steps
### Kompilér det, du har ændret

Kør compileren i hver pakke, du har ændret, for eksempel Appen:

```bash
cd packages/App
npm run compile
```

### Lint kun dine filer

Lint fra repositoryets rod de filer, din branch har ændret, og ret det, ESLint kan rette:

```bash
npm run fix-lint:changed
```

Det tager hver fil, der adskiller sig fra `origin/main`, committet eller ej, og kører ESLint én gang for hvert TypeScript-projekt, de hører til: Én enkelt `npx eslint` over filerne i flere pakker løber tør for hukommelse. Angiv andre filer efter `--` for at linte dem på samme måde:

```bash
node Scripts/Lint/LintByProject.js --fix -- packages/App/path/to/File.ts
```

Undgå `npm run lint` og `npm run fix-lint`: De linter hele repositoryet.

### Kør de tests, der dækker din ændring

Kør fra pakken de testfiler, der betyder noget, i stedet for hele suiten:

```bash
cd packages/App
npx jest Tests/path/to/YourChange.test.ts
```
:::

### Byg Rust-serveren

Serveren er skrevet i Rust: dens crates ligger i `rust/`, og Enterprise Editions i `ee/Rust/`. Udviklingsstakken bygger den fra dit checkout i en Linux-container (`rust/Dockerfile.app`), også på macOS.

Brug Linux for at bygge den med `cargo` uden for containerne. På Debian eller Ubuntu installerer du `build-essential`, `pkg-config` og `libssl-dev` og Rust med rustup, som tager versionen fra `rust/rust-toolchain.toml`. På macOS kører du `cargo` i en Linux-VM eller en Linux-container: `cargo build` direkte på macOS virker ikke endnu ([#14564](https://github.com/OneUptime/oneuptime/issues/14564)).

```bash
cd rust
cargo build -p oneuptime
```

### Databasemigreringer

[Database migrations](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/Docs/migrations/README.md) i repositoryet siger, hvordan du skriver en, og hvad udgivelsen før den skal bruge for at blive ved med at virke. Kort fortalt:

| Database | Sådan tilføjer du en migrering |
| --- | --- |
| PostgreSQL | Kør `cargo run --bin oneuptime -- generate schema-unpack` i `rust/`, og ændr det skema, den skriver ud. Tag det ind igen med `generate schema-pack`, og kør derefter `generate all`, begge på samme måde. Skriv sætningerne i `rust/crates/ou-db-pg/migrations/<timestamp>-<Name>.sql`, og nævn filen i `rust_schema_migrations()` i `rust/crates/ou-db-pg/src/release.rs`: Den kører ikke, før den står der. |
| ClickHouse | Tilføj en post i `BUILTIN_CLICKHOUSE_MIGRATIONS` i `rust/crates/ou-db-ch/src/schema.rs` efter forbillede af de eksisterende. |

## Reference

### Kommandoer

Kør dem fra repositoryets rod.

| Opgave | Kommando |
| --- | --- |
| Start stakken, eller anvend ændringer i `config.env` | `npm run dev` |
| Se en ændring af én tjeneste, f.eks. `app` | `npm run build --services=app && npm run dev --services=app` |
| Genbyg alle images, efter en ændring af afhængigheder | `npm run build`, derefter `npm run dev` |
| Genbyg images helt fra bunden | `npm run force-build-dev`, derefter `npm run dev` |
| Vis de kørende containere | `docker ps` |
| Følg én tjenestes logs | `docker logs -f oneuptime-app-1` |
| Stop stakken og fjern dens containere | `npm run down` |

`npm run down` beholder dine data: PostgreSQL- og ClickHouse-volumenerne overlever den.

### Porte

Udviklingsstakken udgiver datalagrene, så du kan forbinde til dem med dine egne værktøjer. Adgangskoderne står i `config.env`.

| Tjeneste | Adresse | Log ind med |
| --- | --- | --- |
| OneUptime | `http://localhost` | Den konto, du oprettede |
| PostgreSQL | `localhost:5400` | Bruger `postgres`, database `oneuptimedb`, adgangskode `DATABASE_PASSWORD` |
| ClickHouse | `localhost:8189` (HTTP), `localhost:9034` (native) | Bruger `default`, database `oneuptime`, adgangskode `CLICKHOUSE_PASSWORD` |
| Valkey | `localhost:6310` | Adgangskode `VALKEY_PASSWORD` |

## Fejlfinding

:::details npm run dev stopper ved git pull
`npm run dev` kører `git pull` på din nuværende branch, før det bygger. Git nægter på en branch uden upstream, eller når pull ville overskrive dine ikke-committede ændringer. Sæt branchens upstream (for eksempel ved at pushe den med `git push -u origin <branch>`), eller commit dit arbejde, og kør så `npm run dev` igen.
:::

:::details npm run dev stopper, mens det installerer et værktøj
Installer selv værktøjet, for eksempel gomplate eller ts-node, og kør `npm run dev` igen: Det springer alle værktøjer over, der allerede er installeret.
:::

:::details En tjeneste fejler, efter du har ændret dens afhængigheder
Images indeholder stadig de gamle afhængigheder. Genbyg dem med `npm run build`, og start så stakken igen med `npm run dev`. Er det ikke nok, så genbyg helt fra bunden med `npm run force-build-dev`.
:::

:::details Port 80 eller 443 er allerede i brug
Et andet program på din computer, ofte en lokal webserver, optager porten. Stop det, og kør så `npm run dev` igen.
:::

## Næste trin

:::cards
- [Selvhostet arkitektur](/docs/self-hosted/architecture): Hvordan de tjenester, du lige har startet, hænger sammen.
- [Docker Compose](/docs/installation/docker-compose): Kør en udgivet version på en server.
- [API-reference](/docs/api-reference/api-reference): Kald API'et på din lokale instans.
:::
