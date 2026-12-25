# Lokal utveckling

Kör OneUptime från källkoden på din egen dator för att arbeta med det. Utvecklingsstacken bygger varje tjänst från din utcheckning. För att se en ändring bygger du om imagen för den tjänst den hör till.

Vill du i stället köra en publicerad version använder du [Docker Compose](/docs/installation/docker-compose).

## Så fungerar utvecklingsstacken

`npm run dev` förbereder din utcheckning och startar sedan stacken som definieras i `Scripts/Dev/docker-compose.dev.yml`:

```mermaid title="Vad npm run dev gör"
flowchart TB
    Dev["npm run dev"] --> Mode["Ställ config.env på utveckling"]
    Mode --> Prep["Förbered verktyg och Dockerfiles"]
    Prep --> Build["Bygg de images som saknas"]
    Build --> Run["Starta containrarna"]
    Src["Din källkod"] -.->|"kopierad till"| Build
    Run --> Change["Efter en ändring: bygg om dess image"]
```

| Fas | Vad som händer |
| --- | --- |
| Byt till utveckling | Sätter `ENVIRONMENT=development` i `config.env`. |
| Förbered | Frågar efter ditt sudo-lösenord, installerar verktyg som saknas (Git, curl, Node.js, Docker, gomplate, ts-node), kör `git pull` på din aktuella gren, lägger till nya inställningar från `config.example.env` i `config.env` och gör en `Dockerfile` av varje `Dockerfile.tpl`. |
| Bygg | Bygger en image från källkoden för varje tjänst som ännu inte har någon. Det första bygget tar en stund. |
| Kör | Startar containrarna. Var och en kör den kod som dess image byggdes av. |
| Efter en ändring | Inget laddas om av sig självt: bygg om imagen för tjänsten du ändrade, som [Arbeta med koden](#arbeta-med-koden) säger. |

När repositoryts mapp `ee/` finns läser Appen in Enterprise Edition därifrån. Sätt `ONEUPTIME_EDITION=community` i `config.env` för att i stället köra Community Edition.

## Innan du börjar

| Du behöver | Anteckningar |
| --- | --- |
| **Docker** | Docker Desktop på macOS och Windows, eller Docker Engine med pluginet Docker Compose v2 på Linux. |
| **Node.js 26 eller senare, och npm** | Versionen som repositoryts `package.json` kräver och som CI använder. |
| **Git** | För att klona repositoryt. |
| **Sudo-åtkomst** | `npm run dev` frågar efter ditt lösenord innan det installerar något. |
| **Lediga portar 80 och 443** | Stacken serverar OneUptime på `http://localhost` (port 80), och HTTPS på port 443. |

## Starta utvecklingsstacken

:::steps
### Klona repositoryt

```bash
git clone https://github.com/OneUptime/oneuptime.git
cd oneuptime
```

### Skapa config.env

```bash
cp config.example.env config.env
```

Exempelvärdena fungerar som de är för utveckling. Du kan ändra dem, men du behöver inte.

### Starta stacken

```bash
npm run dev
```

Den frågar efter ditt sudo-lösenord, bygger sedan images och startar containrarna i bakgrunden. Följ när Appen startar med `docker logs -f oneuptime-app-1`.

### Öppna OneUptime

Öppna registreringslänken som appen skriver i sin logg när den startar, på raden som börjar med `Create the admin account at`, och registrera dig. Bara en länk med installationstoken i `config.env` kan skapa det första kontot. Det första kontot blir master admin, som kan öppna Admin Dashboard på `http://localhost/admin`.
:::

## Arbeta med koden

Containrarna kör den kod som deras images byggdes av, så att spara en fil ändrar ännu ingenting. Bygg om den image som din ändring hör till och starta dess container på nytt:

| Du ändrade | I | Kommando |
| --- | --- | --- |
| Servern | `rust/`, `ee/Rust/` | `npm run build --services=app && npm run dev --services=app` |
| En dashboard eller statussidorna | `packages/App/FeatureSet/`, `packages/Common/` | `npm run build --services=app && npm run dev --services=app` |
| Den här dokumentationen | `packages/App/FeatureSet/Docs/Content/` | `npm run build --services=app && npm run dev --services=app` |
| Hemsidan | `packages/Home/` | `npm run build --services=home && npm run dev --services=home` |

Kalla varje annan tjänst det som `Scripts/Dev/docker-compose.dev.yml` kallar den, till exempel `probe-1`. Bara `test-server` tar till sig en ändring när du sparar den: dess källkod är monterad i dess container.

Kontrollera din ändring på din dator, utanför containrarna, innan du öppnar en pull request. Installera beroendena för det en gång: kör `npm install` i repositoryts rot, för ESLint, och sedan `npm run install-modules`, som tar bort och installerar om varje pakets `node_modules` och tar en stund.

:::steps
### Kompilera det du har ändrat

Kör kompilatorn i varje paket du har ändrat, till exempel Appen:

```bash
cd packages/App
npm run compile
```

### Linta bara dina filer

Linta från repositoryts rot de filer som din gren har ändrat, och rätta det som ESLint kan rätta:

```bash
npm run fix-lint:changed
```

Det tar varje fil som skiljer sig från `origin/main`, incheckad eller inte, och kör ESLint en gång för varje TypeScript-projekt som de hör till: ett enda `npx eslint` över filerna i flera paket får slut på minne. Ange andra filer efter `--` för att linta dem på samma sätt:

```bash
node Scripts/Lint/LintByProject.js --fix -- packages/App/path/to/File.ts
```

Undvik `npm run lint` och `npm run fix-lint`: de lintar hela repositoryt.

### Kör testerna som täcker din ändring

Kör från paketet de testfiler som spelar roll i stället för hela sviten:

```bash
cd packages/App
npx jest Tests/path/to/YourChange.test.ts
```
:::

### Bygg Rust-servern

Servern är skriven i Rust: dess crates finns i `rust/`, och Enterprise Editions i `ee/Rust/`. Utvecklingsstacken bygger den från din utcheckning i en Linux-container (`rust/Dockerfile.app`), även på macOS.

Använd Linux för att bygga den med `cargo` utanför containrarna. På Debian eller Ubuntu installerar du `build-essential`, `pkg-config` och `libssl-dev`, och Rust med rustup, som hämtar versionen från `rust/rust-toolchain.toml`. På macOS kör du `cargo` i en Linux-VM eller en Linux-container: `cargo build` direkt på macOS fungerar inte än ([#14564](https://github.com/OneUptime/oneuptime/issues/14564)).

```bash
cd rust
cargo build -p oneuptime
```

### Databasmigreringar

[Database migrations](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/Docs/migrations/README.md) i repositoryt säger hur du skriver en, och vad versionen före den behöver för att fortsätta fungera. Kortfattat:

| Databas | Så lägger du till en migrering |
| --- | --- |
| PostgreSQL | Kör `cargo run --bin oneuptime -- generate schema-unpack` i `rust/`, och ändra schemat som den skriver ut. Ta in det igen med `generate schema-pack`, och kör sedan `generate all`, båda på samma sätt. Skriv satserna i `rust/crates/ou-db-pg/migrations/<timestamp>-<Name>.sql`, och ta upp filen i `rust_schema_migrations()` i `rust/crates/ou-db-pg/src/release.rs`: den körs inte förrän den står där. |
| ClickHouse | Lägg till en post i `BUILTIN_CLICKHOUSE_MIGRATIONS` i `rust/crates/ou-db-ch/src/schema.rs`, efter mönster av de befintliga. |

## Referens

### Kommandon

Kör dem från repositoryts rot.

| Uppgift | Kommando |
| --- | --- |
| Starta stacken, eller tillämpa ändringar i `config.env` | `npm run dev` |
| Se en ändring av en tjänst, till exempel `app` | `npm run build --services=app && npm run dev --services=app` |
| Bygg om alla images efter en ändring av beroenden | `npm run build`, sedan `npm run dev` |
| Bygg om images från grunden | `npm run force-build-dev`, sedan `npm run dev` |
| Lista containrarna som körs | `docker ps` |
| Följ loggarna för en tjänst | `docker logs -f oneuptime-app-1` |
| Stoppa stacken och ta bort dess containrar | `npm run down` |

`npm run down` behåller dina data: volymerna för PostgreSQL och ClickHouse finns kvar.

### Portar

Utvecklingsstacken publicerar datalagren så att du kan ansluta till dem med dina egna verktyg. Lösenorden finns i `config.env`.

| Tjänst | Adress | Logga in med |
| --- | --- | --- |
| OneUptime | `http://localhost` | Kontot du skapade |
| PostgreSQL | `localhost:5400` | Användare `postgres`, databas `oneuptimedb`, lösenord `DATABASE_PASSWORD` |
| ClickHouse | `localhost:8189` (HTTP), `localhost:9034` (native) | Användare `default`, databas `oneuptime`, lösenord `CLICKHOUSE_PASSWORD` |
| Valkey | `localhost:6310` | Lösenord `VALKEY_PASSWORD` |

## Felsökning

:::details npm run dev stannar vid git pull
`npm run dev` kör `git pull` på din aktuella gren innan det bygger. Git vägrar på en gren utan upstream, eller när pull skulle skriva över dina ändringar som inte är committade. Ställ in grenens upstream (till exempel genom att pusha den med `git push -u origin <branch>`) eller committa ditt arbete, och kör sedan `npm run dev` igen.
:::

:::details npm run dev stannar när det installerar ett verktyg
Installera verktyget själv, till exempel gomplate eller ts-node, och kör `npm run dev` igen: det hoppar över alla verktyg som redan är installerade.
:::

:::details En tjänst misslyckas efter att du ändrat dess beroenden
Images innehåller fortfarande de gamla beroendena. Bygg om dem med `npm run build` och starta sedan stacken igen med `npm run dev`. Räcker inte det bygger du om från grunden med `npm run force-build-dev`.
:::

:::details Port 80 eller 443 används redan
Ett annat program på din dator, ofta en lokal webbserver, använder porten. Stoppa det och kör sedan `npm run dev` igen.
:::

## Nästa steg

:::cards
- [Egenvärdad arkitektur](/docs/self-hosted/architecture): Hur tjänsterna du just startade hänger ihop.
- [Docker Compose](/docs/installation/docker-compose): Kör en publicerad version på en server.
- [API-referens](/docs/api-reference/api-reference): Anropa API:t för din lokala instans.
:::
