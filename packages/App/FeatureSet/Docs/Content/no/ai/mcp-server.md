# MCP-server

OneUptimes MCP-server lar en AI-assistent jobbe direkte med OneUptime-prosjektet ditt. Koble til Claude, Cursor, VS Code med GitHub Copilot eller en annen klient for Model Context Protocol (MCP), og be den se på en hendelse, spørre etter logger og spor, kvittere for et varsel eller sette opp en monitor: den kaller OneUptimes verktøy med dine tillatelser, eller med en API-nøkkels.

:::cards
- [Koble til en klient](#koble-til-en-klient): Gi klienten serverens adresse, og logg inn.
- [Logg inn med OneUptime](#logg-inn-med-oneuptime): Hva en tilkoblet klient kan gjøre, og hvordan du kobler den fra.
- [Skaff API-nøkkelen din](#skaff-api-nøkkelen-din): For en agent som kjører uten tilsyn.
- [Feilsøking](#feilsøking): Problemer med innlogging, tillatelser og tilkobling.
:::

Denne siden handler om AI-assistenter som kobler til OneUptime. Hvis OneUptime AI i stedet skal bruke verktøyene til andre MCP-servere, for eksempel AWS sine eller GitHub sine, se [Eksterne MCP-servere](/docs/ai/external-mcp-servers).

## Slik fungerer det

MCP-serveren er en del av hver OneUptime-instans, på `/mcp` på samme adresse som dashbordet, og bruker transporten streamable HTTP. Det er ingenting å installere.

- **OneUptime Cloud**: `https://oneuptime.com/mcp`
- **Selvhostet**: `https://your-oneuptime-domain.com/mcp`

```mermaid title="Slik når en klient prosjektet ditt"
flowchart TB
    C["MCP-klienten din:<br/>Claude, Cursor,<br/>VS Code"] -->|"HTTP til /mcp"| M["OneUptimes<br/>MCP-server"]
    M --> W{"Hvordan<br/>identifiserer<br/>klienten seg?"}
    W -->|"den logget inn"| P["Som deg, i<br/>prosjektet<br/>du valgte"]
    W -->|"en API-nøkkel"| K["Som nøkkelen, i<br/>nøkkelens<br/>prosjekt"]
    W -->|"ingen av<br/>delene"| U["Bare verktøy for<br/>offentlige<br/>statussider"]
    P --> A["OneUptimes API,<br/>med nøyaktig de<br/>tillatelsene"]
    K --> A
```

Serveren er tilstandsløs: den utsteder ingen økt-ID-er, og hver forespørsel står på egne ben, så den fungerer bak lastbalanserere og med flere replikaer.

## Hva verktøyene dekker

- **Monitorer**: opprett og konfigurer monitorer, sjekk statusen deres og se historikken deres.
- **Hendelseshåndtering**: opprett, kvitter for og løs hendelser, legg til interne eller offentlige notater, og følg dem til de er løst.
- **Varsler**: kvitter for og løs varsler, legg til notater, og administrer tilstander og alvorlighetsgrader for varsler.
- **Team og vakt**: administrer team og vaktpolicyer.
- **Statussider**: administrer statussider og publiser kunngjøringer.
- **Planlagt vedlikehold**: opprett og administrer vedlikeholdshendelser.
- **Telemetri**: spør etter logger, målinger, spor, unntak, monitorlogger, sikkerhetshendelser og mer, kun lesing.

Det finnes verktøy for å opprette, hente, liste, oppdatere, slette og telle for 68 typer poster, verktøy for å liste og telle for 9 typer telemetri, og verktøy laget for hendelseshåndtering. En type post uten et felt du kan endre etter at den er opprettet, som en hendelses kobling til et varsel, har ikke noe verktøy for å oppdatere. Skrivebeskyttede verktøy har `readOnlyHint`, og alle verktøy som endrer noe, har `destructiveHint`, så en klient kan kjøre skrivebeskyttede kall selv og spørre deg før enhver endring. `openWorldHint` markerer verktøyene som når utover prosjektet ditt: verktøyene for offentlige statussider; endringene som vises på en statusside og sendes til abonnentene på den, som en ny hendelse, en endring av tilstanden dens eller et offentlig notat; invitasjoner, som sendes på e-post til folk som ikke trenger å være med i prosjektet ditt ennå; og verktøyene som oppretter eller endrer en monitor, et datalager eller et BI-verktøy, siden OneUptime deretter kontakter adressen du oppgir. Et mislykket verktøykall kommer tilbake som et verktøyresultat (`isError: true`) med en `statusCode`, detaljene og et forslag, ikke som en MCP-protokollfeil, så agenten kan lese feilen og rette seg selv. Som standard returnerer `tools/list` det kuraterte `core`-verktøysettet (opptil 60 verktøy) slik at IDE-klienter holder seg innenfor grensene sine; legg til `?toolsets=core,incidents,monitors,telemetry` eller `?toolsets=all` for å velge hvilke verktøygrupper som listes. Dato- og fargefelter godtar vanlige ISO-8601-strenger (`"2026-07-04T00:00:00Z"`) og heksadesimale farger (`"#ff0000"`) i tillegg til typede objekter.

## Før du begynner

- En OneUptime-instans: OneUptime Cloud eller selvhostet.
- En MCP-klient, for eksempel Claude Code, Claude, VS Code med GitHub Copilot eller Cursor.
- En OneUptime-konto å logge inn med, eller en OneUptime API-nøkkel for en agent som kjører uten tilsyn. Verktøyene for offentlige statussider trenger ingen av delene.
- På OneUptime Cloud Growth-planen eller høyere: å koble til en MCP-klient er tilgjengelig på de samme planene som API-nøkler.

## Koble til en klient

Gi klienten serverens adresse og ingenting annet. Første gang den trenger dataene dine, åpner den OneUptime i nettleseren din så du kan logge inn (se [Logg inn med OneUptime](#logg-inn-med-oneuptime)). På en selvhostet instans bruker du `https://your-oneuptime-domain.com/mcp` i stedet for `https://oneuptime.com/mcp`.

:::tabs
@tab Claude Code
```bash
claude mcp add --transport http oneuptime https://oneuptime.com/mcp
```
Kjør deretter `/mcp` i Claude Code og velg **oneuptime** for å logge inn.
@tab Claude
I Claude åpner du **Customize → Connectors**, velger **Add custom connector** og skriver inn `https://oneuptime.com/mcp`. Claude ber deg logge inn på OneUptime første gang den trenger dataene dine.
@tab VS Code
Legg dette til i MCP-konfigurasjonen din (se [VS Code med GitHub Copilot](#vs-code-med-github-copilot) for hvor den ligger). VS Code åpner OneUptime så du kan logge inn når du starter serveren:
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
Åpne Innstillinger > Apper og koblinger i ChatGPT, velg Opprett og skriv inn `https://oneuptime.com/mcp`. ChatGPT ber deg logge på OneUptime første gang den trenger dataene dine.
@tab Codex CLI
```bash
codex mcp add oneuptime --url https://oneuptime.com/mcp
```
Kjør deretter `codex mcp login oneuptime` for å logge på.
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

Enhver annen klient som støtter MCP-autorisasjon, fungerer på samme måte: gi den adressen, så finner den resten selv. Se [Logg inn (OAuth 2.1)](#logg-inn-oauth-21) for protokollen.

Dashbordet har også disse stegene, med instansens adresse fylt inn: **Prosjektinnstillinger → KI → MCP-server**. Og fra enhver ressurs (en monitor, en hendelse, en statusside og så videre) utvider du **Utvikler** i sidemenyen og velger **AI-assistenter**: den siden foreslår også prompter som nevner ressursen og ID-en, så assistenten finner den med en gang. For en ressurs som MCP-serveren ennå ikke har verktøy for, for eksempel en monitorgruppe, viser siden hvordan en assistent som kan kjøre kommandoer, i stedet kan jobbe med den gjennom REST-API-et.

## Logg inn med OneUptime

Den enkleste måten å koble til på er å gi MCP-klienten serverens adresse og ingenting annet. Første gang klienten trenger dataene dine, åpner den en OneUptime-side i nettleseren din:

:::steps
1. Logg inn på OneUptime, hvis du ikke allerede er innlogget.
2. Velg prosjektet klienten skal jobbe i.
3. Velg **Lese- og skrivetilgang** eller **Kun lesetilgang**.
4. Klikk **Godkjenn**.
:::

Klienten handler deretter som deg i det prosjektet. Det finnes ingen API-nøkkel å opprette, kopiere eller rotere, og ingenting hemmelig lagres i en konfigurasjonsfil.

Hva en tilkoblet klient kan gjøre:

- **Den har dine tillatelser, og aldri flere.** Det teamene dine lar deg gjøre i prosjektet, er det klienten kan gjøre. Hvis rollen din endres eller du forlater prosjektet, gjelder det fra klientens neste forespørsel. Å forlate prosjektet kobler også fra klienten: autorisasjonen slettes, og du kobler den til igjen hvis du blir med i prosjektet på nytt.
- **Kun lesing betyr kun lesing.** En klient som er godkjent for kun lesing, kan bruke verktøyene `get_`, `list_` og `count_`. Verktøy som oppretter, oppdaterer, sletter, kvitterer eller løser, avvises av MCP-serveren og av OneUptime-API-et bak den. Du kan aldri gi en klient mer tilgang enn den ba om.
- **Den gjelder ett prosjekt.** For å bruke et annet prosjekt kobler du til klienten på nytt og velger det prosjektet.
- **Den fungerer bare gjennom MCP-serveren.** Klientens tilgangstoken godtas av MCP-endepunktet og ingen andre steder. Det kan ikke brukes til å kalle OneUptimes REST-API direkte.
- **Instansadministratorer får ingen særbehandling.** En klient som en masteradmin har koblet til, har det personens team gir i prosjektet, ikke tilgang til hele instansen.

### Administrer tilkoblede klienter

Hver klient som er koblet til ved innlogging, står på **Prosjektinnstillinger → KI → MCP-server**, under **Tilkoblede MCP-klienter**, med hvem som koblet den til, hva den kan gjøre og når den sist ble brukt. Du ser klientene du har koblet til; Prosjekteiere og Prosjektadministratorer ser alles.

Klikk **Koble fra** for å logge ut en klient. Den slutter å virke med en gang.

En klient forblir tilkoblet så lenge den brukes. En klient som ikke er brukt på 30 dager, må logge inn på nytt.

### Styr hvem som kan koble til klienter

Som standard kan alle prosjektmedlemmer koble til en MCP-klient. For å hindre medlemmene i et team i det åpner du teamets side **Tillatelser**, åpner **Flere innstillinger** nederst og legger til tillatelsen **Authorize MCP Client** under **Blokker tillatelser**. Klienter som disse medlemmene allerede har koblet til, slutter å virke med en gang.

Hvis prosjektet krever enkel pålogging, logger du inn på prosjektet med SSO i nettleseren før du godkjenner en klient. Klientens tilkobling varer like lenge som den SSO-innloggingen; når den utløper, eller SSO-leverandøren du logget inn med, slås av eller slettes, kobler du til klienten på nytt.

På OneUptime Cloud er tilkobling av en MCP-klient tilgjengelig på de samme planene som API-nøkler (Growth og høyere).

I Enterprise Edition registreres hver endring en tilkoblet klient gjør, i revisjonsloggen under personen som koblet den til, med klientens navn. Endringer gjort med en API-nøkkel viser nøkkelens navn.

## Skaff API-nøkkelen din

Bruk en API-nøkkel for en agent som kjører uten tilsyn, for eksempel en planlagt jobb eller en CI-pipeline, der ingen er til stede for å logge inn.

:::steps
### Opprett nøkkelen

Gå til **Prosjektinnstillinger → Avansert → API-nøkler** og klikk **Opprett API-nøkkel**. Gi den et navn, for eksempel "MCP Server".

### Velg hva den kan gjøre

Under **Tilgang** velger du **Leser** for en agent som bare leser, eller **Prosjektadministrator** for en som også oppretter, oppdaterer og sletter (se [Tillatelser for API-nøkler](#tillatelser-for-api-nøkler)).

### Kopier nøkkelen

Klikk **Opprett API-nøkkel**. OneUptime viser nøkkelen én gang, i dialogen **Kopier API-nøkkelen din**: kopier den før du trykker på **Ferdig**.
:::

API-nøkler hører til ett prosjekt: MCP-serveren tar prosjektet fra nøkkelen, så opprettingsverktøy trenger aldri et `projectId`-argument.

> [!WARNING]
> Gi aldri en AI-agent en masternøkkel. En OneUptime master-API-nøkkel godtas også i denne headeren og gir administratortilgang til hele instansen. Bruk alltid en prosjekt-API-nøkkel med det minste agenten trenger: en skrivebeskyttet nøkkel er nok for alle verktøyene `get_`, `list_` og `count_`.

## Koble til med en API-nøkkel

Send nøkkelen i headeren `x-api-key`. En forespørsel som har med en API-nøkkel, blir aldri bedt om å logge inn. På en selvhostet instans bruker du ditt eget domene i stedet for `oneuptime.com`.

:::tabs
@tab Claude Code
```bash
claude mcp add --transport http oneuptime https://oneuptime.com/mcp --header "x-api-key: your-api-key-here"
```
@tab Claude Desktop
Legg dette til i `claude_desktop_config.json`, i `~/Library/Application Support/Claude/` på macOS, `%APPDATA%\Claude\` på Windows eller `~/.config/Claude/` på Linux:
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
Inputvariabelen med `"password": true` spør etter nøkkelen når serveren starter, i stedet for å lagre den i klartekst:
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

## VS Code med GitHub Copilot

VS Code 1.99 og nyere støtter MCP-servere direkte i GitHub Copilot Chat.

:::steps
### Sjekk hva du trenger

VS Code 1.99 eller nyere, med GitHub Copilot-utvidelsen installert og innlogget, og GitHub Copilot Chat slått på.

### Åpne MCP-konfigurasjonen

Trykk `Ctrl+Shift+P` (`Cmd+Shift+P` på macOS), skriv "MCP: Open User Configuration" og trykk Enter. Det åpner, eller oppretter, filen `mcp.json`. For bare ett arbeidsområde oppretter du i stedet `.vscode/mcp.json` i det.

### Legg til OneUptime

Lim inn VS Code-konfigurasjonen over: den uten nøkkel for å logge inn, eller den med en API-nøkkel.

### Start serveren

Trykk `Ctrl+Shift+P` (`Cmd+Shift+P` på macOS), skriv "MCP: List Servers" og velg **oneuptime** for å starte den. VS Code ber deg første gang om å stole på serveren, og deretter om å logge inn eller skrive inn API-nøkkelen din.

### Spør Copilot

Åpne GitHub Copilot Chat i agentmodus og spør for eksempel "Hvilke monitorer har jeg i OneUptime?", "Vis meg nylige hendelser" eller "Opprett en ny monitor for https://example.com".
:::

## Autentisering

MCP-serveren fungerer på tre måter.

### Offentlige verktøy (ingen autentisering kreves)

Uten en API-nøkkel eller en innlogging kan en klient bruke de offentlige verktøyene:

- **`oneuptime_help`**: hjelp og veiledning om OneUptimes MCP-verktøy
- **`oneuptime_list_resources`**: ressursene og hva du kan gjøre med hver av dem
- **`oneuptime_describe_resource`**: feltene til en ressurs og hvordan du filtrerer, sorterer og velger på dem
- **`search_docs`**: søk i OneUptimes innebygde dokumentasjon
- **`read_docs`**: les en dokumentasjonsside i full Markdown
- **`get_public_status_page_overview`**: oversikten over en offentlig statusside
- **`get_public_status_page_incidents`**: hendelsene på en offentlig statusside
- **`get_public_status_page_scheduled_maintenance`**: vedlikeholdshendelsene dens
- **`get_public_status_page_announcements`**: kunngjøringene dens

Verktøyene for offentlige statussider tar en statussides ID (en UUID) eller domenenavnet dens. For å bruke bare disse kobler du til med adressen og uten påloggingsdetaljer:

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

En statussides eiere kan slå av MCP-tilgang for den siden: på statussiden åpner du **Deling og rapporter** i delen **Avansert** i sidemenyen, åpner fanen **MCP** og slår av **Aktiver MCP-server**. Bryteren lagres så snart den slås om. MCP-tilgang er på som standard. Mens den er av, returnerer de fire verktøyene `get_public_status_page_*` en feil for den statussiden; statussidens nettsted, RSS-feeden og det offentlige JSON-API-et påvirkes ikke, og statussideverktøyene som krever innlogging (`get_status_page`, `list_status_pages` og så videre), fortsetter å virke for sidens eget prosjekt.

### Logg inn (OAuth 2.1)

Alle andre verktøy må vite hvem som kaller. En klient som ikke sender påloggingsdetaljer og kaller et av dem, får `401 Unauthorized` med en `WWW-Authenticate`-header som peker til serverens metadata for beskyttet ressurs. Det er signalet en MCP-klient reagerer på for å logge deg inn; `initialize`, `tools/list` og de offentlige verktøyene ber aldri om det.

Serveren implementerer [MCP-autorisasjonsspesifikasjonen](https://modelcontextprotocol.io/specification/latest/basic/authorization):

- **Flyt**: OAuth 2.1 authorization code med PKCE (bare `S256`). Tilgangstokener sendes som `Authorization: Bearer`.
- **Oppdagelse**: metadata for beskyttet ressurs (RFC 9728) og metadata for autorisasjonsserver (RFC 8414). Utsteder og ressurs er begge `https://<host>/mcp`.
- **Klientidentitet**: et Client ID Metadata Document (klient-ID-en er en `https`-URL som serveren henter), eller dynamisk klientregistrering (RFC 7591). Ingen klient trenger å registreres av en administrator.
- **Omfang**: `mcp:read` for verktøyene `get_`, `list_` og `count_`; `mcp:write` legger til alle verktøy som endrer noe, og inkluderer `mcp:read`. Et skrivebeskyttet token som kaller et skriveverktøy, får `403` med `error="insufficient_scope"`.
- **Levetid for tokener**: et tilgangstoken varer én time. Et oppdateringstoken varer 30 dager og byttes ut hver gang det brukes; å bruke et oppdateringstoken som allerede er byttet ut, avslutter tilkoblingen.
- **Ressursindikatorer** (RFC 8707): et token utstedes for `https://<host>/mcp` og godtas ingen andre steder.
- **Tilbakekalling** (RFC 7009): å tilbakekalle et av de to tokenene avslutter tilkoblingen.

### API-nøkkel

En agent som kjører uten tilsyn, sender en OneUptime API-nøkkel i en av disse headerne:

- `x-api-key`: OneUptime API-nøkkelen din
- `Authorization`: et bearer-token med API-nøkkelen din (f.eks. `Bearer your-api-key-here`)

Skjemaet `Bearer` skiller ikke mellom store og små bokstaver. En forespørsel som har med en API-nøkkel, blir aldri bedt om å logge inn.

På OneUptime Cloud virker API-nøkler bare mens prosjektet er på **Growth** eller høyere. Under det svarer alle verktøy som trenger nøkkelen, `402` med en melding som nevner planen, og agenten får beskjed om ikke å prøve igjen. Ingenting slettes: nøkkelen virker igjen som den er så snart prosjektet er tilbake på Growth, uten at noe må kobles til på nytt. En klient som er koblet til ved innlogging, handler som en person og fortsetter å virke ([API-nøkler og SCIM under planen sin](/docs/api-reference/api-reference#api-nøkler-og-scim-under-abonnementet-sitt)).

## Tilgjengelige endepunkter

| Endepunkt | Metode | Beskrivelse |
| --- | --- | --- |
| `/mcp` | POST | JSON-RPC-forespørsler for verktøykall og andre operasjoner |
| `/mcp` | GET | Uten en SSE-`Accept`-header: en kort JSON-beskrivelse av serveren. Med en: `405`, fordi den tilstandsløse serveren ikke tilbyr en frittstående SSE-strøm (klienter som følger spesifikasjonen, fortsetter uten den) |
| `/mcp` | DELETE | Gjør ingenting: serveren er tilstandsløs, så det finnes ingen økt å avslutte |
| `/mcp/health` | GET | Helsesjekk |
| `/mcp/tools` | GET | Listen over verktøy, som vanlig REST |

MCP-klienter som logger inn, bruker også OAuth-endepunktene nedenfor. En klient finner dem selv; de er listet for folk som skriver en klient eller setter opp en proxy.

| Endepunkt | Metode | Beskrivelse |
| --- | --- | --- |
| `/mcp/.well-known/oauth-protected-resource` | GET | Metadata for beskyttet ressurs (RFC 9728). Også på `/.well-known/oauth-protected-resource/mcp` |
| `/.well-known/oauth-authorization-server/mcp` | GET | Metadata for autorisasjonsserver (RFC 8414). Også på `/mcp/.well-known/oauth-authorization-server` |
| `/mcp/oauth/authorize` | GET | Autorisasjonsendepunkt: der klienten sender nettleseren din for å logge inn |
| `/mcp/oauth/token` | POST | Token-endepunkt: veksler inn en autorisasjonskode eller et oppdateringstoken |
| `/mcp/oauth/register` | POST | Dynamisk klientregistrering (RFC 7591) |
| `/mcp/oauth/revoke` | POST | Tilbakekalling av tokener (RFC 7009) |

For å sjekke at serveren kjører, og liste verktøyene dens:

```bash
curl https://oneuptime.com/mcp/health
curl https://oneuptime.com/mcp/tools
```

## Verktøy for hendelseshåndtering

Ved siden av verktøyene for hver type post har serveren verktøy laget for å håndtere hendelser og varsler:

- **`acknowledge_incident`** / **`resolve_incident`**: flytt en hendelse til prosjektets tilstand Acknowledged eller Resolved, slik dashbordets knapp gjør
- **`acknowledge_alert`** / **`resolve_alert`**: det samme for varsler
- **`add_incident_note`**: legg til et notat på en hendelse med `visibility: "internal"` (bare de som kan se hendelsen, standard) eller `visibility: "public"` (publisert på statussiden). Markdown støttes
- **`add_alert_note`**: legg til et internt notat på et varsel

En typisk sløyfe: `list_incidents` → `acknowledge_incident` → undersøk med `list_logs` → `add_incident_note` (offentlig) → `resolve_incident`.

Verktøyet **`oneuptime_whoami`** returnerer prosjektet påloggingsdetaljene dine hører til (ID og navn). For en klient som logget inn, sier det også hvem den er logget inn som, og om den kan gjøre endringer. Det er et godt første kall for at en agent skal finne fotfeste, og siden opprettingsverktøy tar `projectId` fra påloggingsdetaljene, trenger agenten aldri å sende en prosjekt-ID.

Verktøyet **`get_setup_health`** sjekker hva som er feilkonfigurert eller mangler i prosjektet (monitorer uten vaktordning, ubekreftede varslingsmetoder, frakoblede sonder, statussider uten monitorer) og returnerer anbefalt løsning for hvert funn. Det endrer ingenting. Det svarer en klient som har logget inn, på samme måte som siden Oppsettets helse svarer et medlem av prosjektet, og det avviser en API-nøkkel.

Verktøyet **`oneuptime_call_read_tool`** kjører et hvilket som helst skrivebeskyttet prosjektverktøy funnet via `oneuptime_list_resources` — som `list_security_events`, `get_runbook` eller `get_data_table_lineage` — selv når det ikke er oppført direkte i standardverktøysettet `core`. Send inn `tool` og et valgfritt `arguments`-objekt. Det endrer ingenting og avviser skriveverktøy; koble til med `?toolsets=all` eller et domeneverktøysett for å kalle skriveverktøy utenfor `core`.

Verktøyet **`get_data_table_freshness`** forteller en agent om en tabell som Data Observability overvåker er fersk før den bruker dataene: fersk eller forsinket målt mot tabellens egen rytme, når den sist ble endret, de åpne varslene, og hvordan den siste kjøringen av hver pipeline som skriver den gikk. Oppgi `table` som `schema.table`, bare tabellens navn eller ID-en. Det endrer ingenting.

Verktøyet **`get_data_table_lineage`** forteller en agent hva en overvåket tabell er bygget fra og hva som er bygget fra den, før den endrer tabellen eller stoler på dataene: oppstrøms- og nedstrømstabellene som er forsinket, slettet, har åpne varsler eller der pipelinen feilet på siste kjøring, de nærmeste først, hver med hvor mange trinn unna den er, så resten, pipelinene som laster kildene dens utenfra, og BI-dashbordene som er bygget på den. Det går tre trinn i hver retning, eller opptil fem med `depth`. Oppgi `table` som for `get_data_table_freshness`. Det endrer ingenting.

Verktøyet **`oneuptime_move_in_list`** flytter en rad i en ordnet liste, for eksempel en alvorlighetsgrad, en hendelsestilstand eller en monitorstatus, til en annen rads plass, slik det å dra den i dashbordet gjør: radene imellom flytter seg én plass, og det svarer med hver rad der nummeret endret seg. Oppgi `resource` (for eksempel `Incident Severity`), radens `id` og `placeOfId`, ID-en til raden den tar plassen til. Å skrive en rads nummer med dens `update_`-verktøy plasserer bare den raden, ved siden av en rad som allerede har det nummeret.

## Verktøy for undersøkelser

Disse verktøyene finner ut hva som har skjedd i prosjektet ditt, ut fra telemetrien, infrastrukturen, hendelsene og varslene, monitorene og SLO-ene, og hvem som ble tilkalt. De endrer ingenting, så en skrivebeskyttet tilkobling kan også bruke dem:

- **`lookup_context`**: prosjektets tjenester, navnene på målingene og attributtene telemetrien har, slik at de andre verktøyene kalles med de nøyaktige navnene
- **`search_logs`** / **`log_histogram`**: logglinjene som samsvarer, og hvor mange det er av hver alvorlighetsgrad over tid
- **`get_trace`** / **`query_traces`**: spansene i ett spor som et tre, og hvor lang tid operasjoner tar, og hvor ofte de feiler
- **`query_metrics`**: en måling over tid, som ett tall eller som én serie for hver verdi av et attributt
- **`baseline_anomaly`**: om en måling er normal for denne timen i uken, vurdert ut fra hvordan den var i tidligere uker
- **`top_exceptions`**: de åpne unntakene som er sett flest ganger, når hvert av dem ble sett første og siste gang, og hvor i koden det skjedde
- **`get_profile_hotspots`** / **`compare_profiles`** / **`get_profile_function`**: hva en profilert tjeneste bruker CPU-tiden sin eller minnet sitt på, hva som brukte mer av det etter en endring, og én funksjons andel av det
- **`recent_changes`**: utrullinger, endringer i tilkoblede skykontoer, nye unntak, monitorer som gikk ned eller kom opp igjen, og vedlikehold, i én liste, det nyeste først
- **`get_change_details`**: én endring fra `recent_changes`, ut fra dens `changeId`: tjenesten, versjonen, commiten og miljøet, og for en utrulling der commiten ligger i et repositorium på GitHub, GitLab, Forgejo eller Gitea som er koblet til OneUptime, og som du kan lese, commitene den har levert siden tjenestens forrige utrulling, med pull-forespørslene eller merge requestene deres og filene de endret
- **`query_feature_flag_impact`**: om en variant av et funksjonsflagg som telemetrien din nevner (OpenTelemetry `feature_flag.*`), gjorde det dårligere enn flaggets grunnlinje: feilraten for spansene, p99-latensen, unntak per span og RUM-økter med en feil, regresjonene først
- **`find_code_for_exception`**: for et unntak fra `top_exceptions`, repositoriet koden ligger i, når det er koblet til OneUptime, og filene og linjene stack tracen nevner, og for hver av dem om `read_code_file` åpner den
- **`search_code`** / **`read_code_file`**: filstiene i et repositorium som er koblet til OneUptime, funnet ut fra en del av navnet, og linjene i en fil, nummerert, på hovedgrenen, en annen gren eller en commit, der verdier som ligner hemmeligheter eller personopplysninger, er skjult
- **`query_incidents`** / **`query_alerts`**: de åpne hendelsene eller varslene, eller de siste, med tilstand, alvorlighetsgrad og eiere; eller én hendelse eller ett varsel i sin helhet, ut fra ID-en
- **`search_incidents`** / **`search_alerts`**: tidligere hendelser eller varsler, funnet ut fra hva som skjedde, uansett hvilke ord du bruker, de nærmeste først
- **`get_incident_timeline`** / **`get_alert_timeline`**: hva som ble gjort med en hendelse eller et varsel, når og av hvem: tilstandsendringene, notatene og feeden
- **`get_ai_investigation`**: hva OneUptime AI fant i undersøkelsen av en hendelse eller et varsel: rotårsaksanalysen den la ut på tidslinjen, hvordan de siste kjøringene gikk, eller hvorfor ingen har kjørt ennå
- **`query_monitors`**: monitorene med statusen sin, først de det er noe galt med, eller én av dem med eierne og når statusen sist endret seg
- **`query_slos`**: SLO-ene med hvordan det gikk med dem ved den siste evalueringen, eller ett av dem med reglene og feilbudsjettpolicyen
- **`query_on_call_policies`** / **`get_on_call_status`** / **`query_on_call_pages`**: hvem hver vaktpolicy tilkaller, hvem som har vakt nå, og tilkallingene som ble sendt, og hvem som bekreftet dem. Om en person ble varslet, er det bare personen selv som får lese, så når du er logget inn, ser du om du selv ble varslet, og en API-nøkkel får ikke bruke `query_on_call_pages`
- **`query_runbooks`**: runbookene, eller én av dem med hva hvert trinn gjør, og hvordan de siste kjøringene gikk
- **`query_rum_applications`** / **`query_rum_web_vitals`**: applikasjonene folk bruker, og om det kommer data fra hver av dem, og hvor raskt sidene i én av dem vises, sammenlignet med perioden før
- **`query_ai_insights`**: de tidlige signalene OneUptime AI fant i telemetrien (nye unntak eller topper i unntak, topper i feillogger, tregere spor, drift i målinger), de siste først, med hvordan hvert av dem ble vurdert; eller ett av dem med bevisene
- **`list_ai_insights`**: de samme innsiktene, slik verktøysettet closed-loop viser dem: kan også filtreres etter alvorlighetsgrad, type og vurdering, med AI-kjøringene som vurderte og rettet hver av dem, og en lenke til hver, eller én av dem med bevisene
- **`list_auto_remediation_suggestions`**: rettelsene OneUptime AI foreslo for hendelsene og varslene du kan se, de siste først: hver med runbooken eller kommandoplanen sin, hvorfor AI foreslo den, om den ble kjørt, og om rettelsen holdt. Kan filtreres etter hendelse, varsel, status eller verifisering
- **`list_code_tasks`**: hva folk og OneUptime har bedt AI om å gjøre i koden i repositoriene du kan lese, det siste først, slik **Kode** viser det: tilstanden til hver forespørsel, det siste svaret, pull-forespørselen og linjene den endret. Kan avgrenses til ett repositorium, til en tilstand, en tittel eller et nummer, eller vise produksjonsgjennomgangene av pull-forespørsler i stedet
- **`get_ai_outcomes`**: hva arbeidet til OneUptime AI har ført til de siste tolv ukene, slik **KI** > **Resultater** viser det: tilkallingene det har hindret i å vekke folk, rettelsene produksjonen har verifisert, rotårsakene folk har bekreftet, hva det har gjort for Datasikkerhet, og lekkasjene som ble fanget opp før de ble flettet inn, uke for uke. Med `part` og `outcome` får du postene som ett av disse tallene teller
- **`query_telemetry_resources`** / **`query_resource_telemetry`**: infrastrukturen prosjektet overvåker (verter, klynger, Docker- og Podman-verter, virtualisering og lagring, databaser, nettverksenheter, serverløse funksjoner, IoT-flåter og skyressurser), og når hver av dem sist ble sett, og målingene, loggmengden eller operasjonene til én ressurs
- **`query_containers`**: containerne på en Docker- eller Podman-vert: først de som har sluttet å rapportere, deretter de som bruker mest CPU eller minne, eller som starter oftest på nytt
- **`search_security_events`** / **`security_event_summary`**: hva som ble gjort, av hvem og hva det gjaldt, og hvor mange sikkerhetshendelser det var av hver klasse og alvorlighetsgrad. Disse to nevner adresser og personer, som svaret fra alle andre verktøy utelater

Et verktøy leser det API-nøkkelen eller den som er logget inn, har lov til å lese i dashbordet, og ingenting mer. Svaret utelater hemmeligheter og personopplysninger, unntatt personopplysningene i sikkerhetshendelsene, og lenker til siden i dashbordet som viser det samme. Koble til med `?toolsets=sre` for å få alle disse verktøyene på listen.

Verktøyet **`confirm_or_dismiss_insight`** gjør det samme som knappene **Bekreft** og **Avvis** på en innsikt: `verdict: "Confirmed"` sier at funnet var verdt å si fra om, og `verdict: "Dismissed"` sier at det ikke var det, og lukker innsikten. Bekrefter du en avvist innsikt, åpnes den igjen. Svarene dine forteller OneUptime hvilke av funnene som hjelper. Verktøyet endrer innsikten, så en skrivebeskyttet tilkobling kan ikke bruke det; koble til med `?toolsets=closed-loop` for å få det på listen.

Verktøyet **`start_code_task`** ber AI om å jobbe i et repositorium, slik forespørselsfeltet i **Kode** gjør: `message` sier hva som skal undersøkes eller rettes, og en `incidentId`, `alertId` eller `aiInsightId` legger ved det du ser på. Det samme gjelder for verktøyet som for en forespørsel i **Kode**: prosjektets plan, tillatelse til å redigere repositoriet, at AI er slått på i prosjektet, repositoriets tilkobling, en LLM-leverandør, de daglige grensene og en Runner som er tilkoblet. Oppgaven starter fra repositoriets hovedgren, eller fra `baseBranch`, og åpner en pull-forespørsel når den endrer kode; `list_code_tasks` viser hvordan det går. Verktøyet setter i gang arbeid, så en skrivebeskyttet tilkobling kan ikke bruke det; koble til med `?toolsets=closed-loop` for å få det på listen.

Verktøyet **`watch_pull_request_in_production`** ber OneUptime om å følge en pull-forespørsel som en person eller en annen agent har åpnet, ikke OneUptime selv, gjennom fletting og utrulling til en dom fra produksjonen: `pullRequestUrl`, eller `codeRepositoryId` og `pullRequestNumber`, sier hvilken, og `checkType` sier hva produksjonen må vise, for eksempel et unntak som slutter å oppstå, eller et span som blir raskere. Verktøyet **`get_pull_request_production_verdict`** leser hvor en pull-forespørsel som følges, står: ikke startet, venter på utrullingen sin, overvåkes, verifisert, regresjon eller kan ikke verifiseres, med hva som ble rullet ut og når. Å følge en pull-forespørsel endrer hva OneUptime følger, så en skrivebeskyttet tilkobling kan bare lese dommer.

Verktøyet **`trigger_runbook`** starter en kjøring av en runbook, slik **Kjør** på siden dens gjør: `runbookId` sier hvilken, en `incidentId`, `alertId` eller `scheduledMaintenanceId` knytter kjøringen til det den gjelder, og `inputs` gir trinnene verdiene deres. Det samme gjelder for verktøyet som for å starte en kjøring i dashbordet: tillatelse til å kjøre runbooks, en tildeling med etiketter som når runbooken, en hendelse, et varsel eller en vedlikeholdshendelse du kan lese, og for en privat hendelse eller et privat varsel begrensningen til eierne. Verktøyet setter i gang arbeid, så en skrivebeskyttet tilkobling kan ikke bruke det; koble til med `?toolsets=closed-loop` eller `?toolsets=workflows` for å få det på listen.

Verktøyet **`trigger_workflow`** kjører en arbeidsflyt, slik **Kjør arbeidsflyt** i Bygger gjør: `workflowId` sier hvilken, `data` gir utløseren det den skal kjøre med, `isDryRun` kjører den uten trinnene som endrer noe, og `failOnUnresolvedReferences` stopper den ved en `{{...}}`-referanse som ikke gir noe. I en arbeidsflyt der utløseren gjelder en post, angir du posten med nummeret, for eksempel `INC-8`, eller med ID-en. Det samme gjelder for verktøyet som for å kjøre en arbeidsflyt i dashbordet: tillatelse til å kjøre arbeidsflyter, en tildeling med etiketter som når arbeidsflyten, og tillatelsene arbeidsflyten kjører med. En arbeidsflyt som er slått av, kjører bare når en person starter den, som en testkjøring, så en API-nøkkel kan ikke starte en slik. Verktøyet setter i gang arbeid, så en skrivebeskyttet tilkobling kan ikke bruke det; koble til med `?toolsets=closed-loop` eller `?toolsets=workflows` for å få det på listen.

## Verktøy for å sette opp ting

Serveren har også oppsettshandlingene til Spør AI, ett kall hver: det du setter opp, i stedet for én post om gangen. Hver oppretter postene som Spør AI og de veiledede oppsettene oppretter for de samme svarene, med de samme kontrollene:

- **`set_up_website_monitoring`**: en monitor for et nettsted eller et API på en adresse, som åpner en hendelse når adressen ikke svarer eller svarer med en feil. Den er din, og en adresse som en monitor allerede sjekker, får ikke en til
- **`set_up_service_monitor`**: en av monitorene det veiledede oppsettet for telemetri anbefaler for en tjeneste som sender telemetri: for mislykkede forespørsler, trege forespørsler, ubehandlede unntak eller en økning i feillogger. Den åpner et varsel for teamet ditt, og en monitor tjenesten allerede har, får ikke en til
- **`set_up_paging`**: i et prosjekt som ennå ikke tilkaller noen, den første vaktpolicyen, som tilkaller deg og personene og teamene du nevner ved hver ny hendelse og hvert nytt varsel
- **`add_to_on_call_policy`**: medlemmer og team lagt til i en vaktpolicy prosjektet har, på et av nivåene eller som et nytt nivå som tilkaller dem når ingen kvitterer. Den et nivå allerede tilkaller, blir ikke lagt til to ganger. Den som er invitert og ikke har blitt med ennå, blir lagt til med adressen invitasjonen gikk til, og tilkalt når de blir med. En adresse uten invitasjon til prosjektet blir ikke lagt til
- **`invite_people`**: personer invitert til prosjektet på e-post. Hver av dem får en invitasjon på e-post i ditt navn, og en adresse som allerede er i prosjektet, blir ikke invitert på nytt. De blir først tilkalt når de blir med, og `add_to_on_call_policy` kan legge dem til i en vaktpolicy med adressen deres før det
- **`set_how_to_reach_me`**: hvordan tilkallinger når deg, for eksempel en SMS med en gang og en samtale etter fem minutter. Den erstatter innstillingene dine i Slik når man meg og bruker bare metodene du har bekreftet. Et nummer for SMS eller anrop som en administrator har lagt til for deg, teller her som bekreftet hvis serveren din sender tilkallinger til det før du bekrefter det
- **`publish_status_page`**: en offentlig statusside som viser monitorene du nevner
- **`add_monitors_to_status_page`**: monitorer satt på en statusside prosjektet har
- **`who_is_told`**: hvem som får beskjed når en monitor er nede, og hva som ville hindret at noen blir nådd. Den endrer ingenting

De handler som deg, pålogget med OAuth: en API-nøkkel for et prosjekt kan ikke bruke de åtte som oppretter noe. Klienten din spør deg før hver av dem, og svaret sier hva som ble opprettet. Det som mangler, for eksempel en tillatelse, en adresse eller plass i abonnementet, sies før noe opprettes.

## Verktøy for Datasikkerhet

Serveren har også [Datasikkerhet-handlingene til Spør AI](/docs/data-security/integrations#spør-ai), ett kall hver. Hver gjør nøyaktig den endringen knappen gjør i Datasikkerhet, som deg og med dine tillatelser, etter de samme sjekkene:

- **`query_data_security_proposals`**: det OneUptime AI foreslår og som venter på en person, de mest risikable først. Med `which: "data-types"` datatypene det har funnet og som skanninger ennå ikke ser etter: navn, kategori og sensitivitet for hver, hvordan den ble bevist, og datalagrene og feltene den står i, aldri en verdi. Den endrer ingenting
- **`draft_data_security_rule`**: en residens-, eier- eller etikettregel laget fra en setning, som «personopplysninger fra EU må bli i EU», med datalagrene den treffer i dag. Den endrer ingenting
- **`scrub_data_security_finding`**: **Rens** på et funn i telemetrien
- **`judge_data_security_finding`**: **Bekreft**, eller **Ikke sensitivt** med en begrunnelse, og det samme for lignende funn
- **`change_data_security_issue`**: **Gjenåpne**, **Tildel**, **Godta risiko** eller **Ikke et problem**
- **`set_data_store_owners`**: eierne av et datalager, lagt til eller fjernet
- **`save_data_security_rule`**: en regel som `draft_data_security_rule` laget
- **`respond_on_data_store`**: en responshandling gjennom datalagerets skytilkobling, som **Blokker offentlig tilgang**
- **`fix_data_security_issue_with_ai`**: **Fiks med AI**, en pull-forespørsel som noen går gjennom og fletter
- **`decide_data_security_proposal`**: **Godkjenn** eller **Avvis** på et forslag

Spør AI spør en person før noen av disse i alle moduser, på et kort som sier hva som endres, hva som slutter å virke og hva det koster: å respondere på et datalager, **Ikke sensitivt**, **Godta risiko**, **Ikke et problem**, å endre eierne av et datalager, å lagre en regel, å avgjøre et forslag, en rensing som noe leser, og **Bekreft** i et prosjekt som varsler noen ved et kritisk problem. Denne serveren kan ikke vise deg det kortet, så den avviser dem, sier hvorfor og nevner siden i OneUptime der du gjør endringen. Ingenting kjøres noen gang uten det.

Det samme gjelder verktøyene for å opprette, oppdatere og slette, både for en klient som er pålogget med OAuth og for en API-nøkkel, uansett hvilke tillatelser den har: En skriveoperasjon som gjør en av de endringene, avvises med de samme ordene, og svaret nevner den samme siden. `update_data_security_issue` setter ikke `status` til `Accepted` eller `Not an issue`, `update_data_store_finding` slår ikke på `isSuppressed`, og heller ikke `isConfirmed` der noen varsles ved et kritisk problem, og `create_residency_rule` lagrer ingen regel. De gjør heller ikke det OneUptime AI spør en person om først, uansett hva reglene dens sier: en datatype som slås av i `disabledDataTypeIds`, et sted som holdes utenfor skanningene av et datalager i `scanExclusions`, eller et steg i en sikkerhetsplaybook som begrenser en trussel eller responderer på et datalager uten at noen har godkjent det. Og `update_label` gir ikke en etikett som sier produksjon, som `Production` eller `env: prod`, et navn som ikke sier det, og `delete_label` sletter ingen slik: En slik etikett holder skyressursene den står på unna tidsplaner utenfor arbeidstid og AI-regler som handler uten å spørre, og avvisningen nevner **Prosjektinnstillinger → Grunnleggende → Etiketter**, der du gjør endringen.

Alle andre skriveoperasjoner gjøres som før: et problem som gjenåpnes, tildeles eller løses, et funn som merkes som sensitivt igjen, en regel som får nytt navn eller slås av, en datatype som slås på igjen, enhver annen etikett som får nytt navn eller slettes. `oneuptime_describe_resource` sier hvilke skriveoperasjoner for en ressurs som avvises, og agenten får beskjed om ikke å prøve noen av dem igjen og heller ikke å gjøre dem på en annen måte.

De andre handler som deg, pålogget med OAuth: En API-nøkkel for prosjektet kan ikke bruke dem og bruker bare de to som ikke endrer noe. På en selvdriftet server lar `MCP_READ_ONLY=true` bare verktøyene som ikke endrer noe, være igjen, og `MCP_ALLOW_DESTRUCTIVE=false` avviser å fjerne eierne av et datalager, noe som sletter dem.

## Spørre etter telemetri

Logger, målinger, spor (spans), unntak, monitorlogger og de andre typene telemetri kommer som skrivebeskyttede verktøy `list_` og `count_` (`list_logs`, `list_metrics`, `list_spans`, `list_exception_instances`, `list_monitor_logs` og `count_`-tvillingene deres). Telemetri kommer inn gjennom OpenTelemetry, så det finnes ingen opprettingsverktøy.

Spør alltid etter telemetri med et tidsrom. Et spørrefelt tar en verdi, eller et operatorobjekt:

```json
{
  "query": {
    "time": { "_type": "GreaterThan", "value": "2026-07-04T00:00:00.000Z" }
  },
  "sort": { "time": "DESC" },
  "limit": 50
}
```

Operatorene er `EqualTo`, `NotEqual`, `IsNull`, `NotNull`, `EqualToOrNull`, `GreaterThan`, `LessThan`, `GreaterThanOrEqual`, `LessThanOrEqual`, `InBetween`, `Search` og `Includes`. Sorteringsverdier er `"ASC"` eller `"DESC"`.

Verktøyene `list_` og `count_` tar et hvilket som helst felt, slik at listen over verktøy er liten nok til at en klient kan laste den inn på én gang. For å se feltene til en ressurs, hva hvert felt betyr og hvilke operatorer det tar, kaller en agent `oneuptime_describe_resource` med ressursen eller ett av verktøyene dens, for eksempel `Incident` eller `list_incidents`.

De andre `list_`-verktøyene, for hendelser, monitorer og alle andre slags poster, sorterer slik API-et gjør: et felt tar en retning, eller `{ "direction": "DESC", "nulls": "LAST" }` for å sette postene uten en verdi i det sist, og en relasjon til én post sorterer etter et felt i posten den nevner, som i `{ "incidentSeverity": { "order": "ASC" } }`. `oneuptime_describe_resource` merker hver slik relasjon med `sort` og nevner feltene den sorterer etter under `sortBy`.

## Feltvalg og paginering

Verktøyene `get_` og `list_` tar en valgfri `select`-matrise med feltnavn. Som standard kommer alle lesbare felt tilbake unntatt de tunge (JSON, svært lang tekst og HTML-kolonner), som må bes om i `select`. En tilstand, en status eller en alvorlighetsgrad kommer tilbake med navnet sitt ved siden av ID-en: en hendelses `currentIncidentState` som `{"_id": ..., "name": "Resolved", "isResolvedState": true}`, dens `incidentSeverity` med sitt `name`, et varsels tilstand og alvorlighetsgrad på samme måte, og en monitors `currentMonitorStatus` med om den er i drift eller offline. Slik kan en agent ut fra `list_incidents` alene si hvilke hendelser som fortsatt er åpne, og hvor alvorlig hver av dem er.

Hemmelige felt, for eksempel `webhookSecretKey` for en arbeidsflyt eller `incomingRequestSecretKey` for en monitor, utelates også. Et verktøy returnerer et slikt felt bare når `select` nevner det, og bare til en som har lov til å lese det. `oneuptime_describe_resource` merker dem med `secret`. En klient som er koblet til med **Kun lesetilgang**, får aldri en hemmelig nøkkel som bare personer som har lov til å endre posten, kan lese, som disse to: Den som har en av dem, kan kjøre arbeidsflyten eller sende data for monitoren. Skal en klient kunne lese en, kobler du den til på nytt og velger **Lese- og skrivetilgang**.

Listeverktøy blar med `limit` (10 som standard, maks 100) og `skip`, og hvert listesvar sier nøyaktig hva det returnerte:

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

## Brukseksempler

### Hverdagsspørsmål

```text
"What's the current status of all my monitors?"
"Show me incidents from the last 24 hours"
"List the teams in this project"
"Show me our on-call policies"
```

### Monitorer og hendelser

```text
"Create a new website monitor for https://example.com that checks every 5 minutes"
"Set up an API monitor for https://api.example.com/health with a 30-second timeout"
"Disable the monitor for staging.example.com while we're doing maintenance"
"Create a high-priority incident for the database outage affecting user authentication"
"Add a note to incident #123 saying 'Database connection restored, monitoring for stability'"
"Mark incident #456 as resolved"
```

### Statussider

```text
"Update our status page to show 'Investigating Payment Issues' for the payment service"
"Create a status page announcement about scheduled maintenance this weekend"
```

### Spørringer mot offentlige statussider (ingen API-nøkkel kreves)

Disse fungerer uten påloggingsdetaljer, med bare verktøyene for offentlige statussider:

```text
"What's the current status of status.example.com?"
"Show me recent incidents from the OneUptime status page"
"Are there any maintenance events on status.acme.com?"
"Get the latest announcements from my public status page with ID abc123-..."
```

### Flere steg på en gang

```text
"Create a scheduled maintenance window for Saturday 2-4 AM, disable all monitors for api.example.com during that time, and update the status page"
"Show me all monitors that have been down in the last hour, create incidents for any that don't already have one"
```

## Tillatelser for API-nøkler

| Hva agenten gjør | Velg under **Tilgang** |
| --- | --- |
| Leser bare | **Leser**, eller legg til lesetillatelser på nøkkelens side |
| Oppretter, oppdaterer og sletter også | **Prosjektadministrator**, eller legg til rollen Prosjektadministrator på nøkkelens side |

Gi hver nøkkel det minste den trenger, roter nøkler jevnlig, ha en egen nøkkel for hvert miljø, og følg med på hva hver nøkkel gjør i OneUptime.

## Konfigurasjon ved selvhosting

Innlogging fungerer rett ut av boksen på en selvhostet instans. To innstillinger endrer det:

| Miljøvariabel | Helm-verdi | Hva den gjør |
| --- | --- | --- |
| `DISABLE_MCP_OAUTH` | `mcpOAuth.disabled` | Sett til `true` for å slå av innlogging. OAuth-endepunktene leveres ikke lenger, og MCP-serveren godtar bare API-nøkler. Ingenting slettes; tilkoblede klienter virker igjen når det slås på igjen. |
| `DISABLE_MCP_OAUTH_CLIENT_ID_METADATA_DOCUMENTS` | `mcpOAuth.disableClientIdMetadataDocuments` | Sett til `true` på en instans som ikke kan nå internett. En klient kan identifisere seg med en URL som OneUptime henter; med denne innstillingen registrerer klienter seg i stedet direkte hos instansen din, noe som ikke krever noen utgående forespørsel. |

Hvis du kjører din egen omvendte proxy foran OneUptime, sender du `/.well-known/oauth-protected-resource` og `/.well-known/oauth-authorization-server` (og alt under dem) videre til OneUptime sammen med `/mcp`. Den medfølgende ingressen gjør det allerede.

Serveren bygger hver OAuth-URL fra innstillingene `HOST` og `HTTP_PROTOCOL`, så de må samsvare med adressen folk bruker for å nå instansen din.

## Feilsøking

### Problemer med innlogging

- **Klienten ber meg aldri om å logge inn**: klienten støtter kanskje ikke MCP-autorisasjon, eller den er konfigurert med en API-nøkkel-header, som har forrang. Fjern headeren for å logge inn i stedet.
- **Prosjektet mitt er grått på autorisasjonssiden**: siden sier hvorfor ved siden av prosjektnavnet: prosjektets plan inkluderer ikke tilkobling av MCP-klienter, prosjektet krever SSO og denne nettleseren har ikke logget inn på det med SSO, eller teamet ditt er blokkert fra å koble til klienter.
- **Et verktøy avvises som "read-only"**: klienten ble godkjent for kun lesing. Koble den til på nytt og velg **Lese- og skrivetilgang**.
- **Klienten sluttet å virke**: den ble koblet fra, ble ikke brukt på 30 dager, du ble fjernet fra prosjektet, eller prosjektets SSO-innlogging utløp eller leverandøren ble slått av. Koble den til på nytt.
- **Selvhostet - klienten sier at den ikke finner autorisasjonsserveren**: sjekk at `HOST` og `HTTP_PROTOCOL` samsvarer med den offentlige adressen din, og at proxyen din sender stiene `/.well-known/oauth-*` videre.

### Tillatelsesfeil

API-nøkkelen, eller for en klient som logget inn din egen konto, trenger de riktige tillatelsene: lesetilgang for å liste poster, skrivetilgang for å opprette og oppdatere dem, og slettetilgang for å fjerne dem.

### Tilkoblingsproblemer

Sjekk at OneUptime-adressen er riktig og kan nås, at API-nøkkelen er gyldig, og at helseendepunktet svarer (se [Tilgjengelige endepunkter](#tilgjengelige-endepunkter)).

### Ugyldig API-nøkkel

- Sjekk API-nøkkelen i OneUptime-innstillingene dine, uten ekstra mellomrom eller tegn
- Sjekk at nøkkelen ikke er utløpt
- På OneUptime Cloud betyr en `402` som sier at API-nøkler krever Growth-planen, at prosjektet ligger under den: oppgrader prosjektet under **Prosjektinnstillinger → Fakturering og fakturaer → Fakturering**, så virker den samme nøkkelen igjen

### Øktfeil

MCP-serveren er tilstandsløs: den verken utsteder eller sporer økt-ID-er, så hver forespørsel virker mot enhver replika. En klient som sender en `mcp-session-id`-header fra en eldre serverversjon, kan utelate den; den ignoreres. Oppdater en eldre klientkonfigurasjon som forventer at serveren returnerer en økt-ID.

## Tilgjengelige ressurser

| Område | Poster med verktøy for å opprette, hente, liste, oppdatere, slette og telle |
| --- | --- |
| Overvåking | Monitor, Monitor Status, Monitor Status Event |
| Hendelser | Incident, Incident State, Incident Severity, Incident State Timeline, Incident Public Note, Incident Internal Note, Incident Alert, Postmortem Action Item, Postmortem Comment, Postmortem Status, Postmortem Version |
| Varsler | Alert, Alert State, Alert Severity, Alert State Timeline, Alert Internal Note |
| Statussider | Status Page, Status Page Announcement |
| Planlagt vedlikehold | Maintenance Event, Scheduled Maintenance State, Scheduled Maintenance State Timeline |
| Team og vakt | Team, On-Call Policy, On-Call Schedule |
| Etiketter | Label |
| Tjenester, SLO-er og verter | Service, Service Level Objective, Host |
| Arbeidsflyter og runbooks | Workflow, Runbook |
| Sikkerhet | Security Case, Security Case Evidence, Security Case Note, Security Case Priority, Security Case Status, Security Case Task, Security Detection, Security Playbook |
| Datasikkerhet | Data Store, Data Store Finding, Data Store Access Entry, Data Security Identity, Data Flow, Data Security Issue, Data Security Scan, Data Security Setting, Check Setting, Compliance Setting, Custom Data Type, Residency Rule |
| Dataobserverbarhet | Data Asset, Data Check, Data Observability Setting, Data Pipeline, Data Product, Data Reconciliation, BI Tool, BI Dashboard, Warehouse Job |
| Sky | Cloud Budget, Cloud Cost Group, Cloud Cost Line Item, Cloud Cost Report, Cloud Cost View, Required Tag |

| Område | Telemetri med bare verktøy for å liste og telle |
| --- | --- |
| Observerbarhet | Log, Metric, Span, Exception Instance, Monitor Log |
| Sikkerhet | Security Event, Threat Intel Indicator |
| Endringer og kostnader | Change Event, Kubernetes Cost Allocation |

Verktøyene har navn i snake case: `create_incident`, `get_incident`, `list_incidents`, `update_incident`, `delete_incident` og `count_incidents`, eller `list_logs` og `count_spans` for telemetri. `create_incident` og `create_alert` tar også `ownerUsers` og `ownerTeams`: id-ene til brukerne og teamene som eier posten fra starten, og som får beskjed om at den er opprettet.

## Neste steg

:::cards
- [Spør AI](/docs/ai/ask-ai): Spør heller om prosjektet ditt inne i OneUptime.
- [OneUptimes API-referanse](/docs/api-reference/api-reference): REST-API-et bak hvert verktøy.
- [Tillatelser](/docs/permissions/index): Hva en rolle, et team eller en API-nøkkel kan gjøre.
:::
