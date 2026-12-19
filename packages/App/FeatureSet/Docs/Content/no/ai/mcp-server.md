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

## Tools not available yet

This server does not offer the following tools of OneUptime's MCP server yet. They are not listed, and a client that calls one by name is told that nothing was done and which issue tracks what the tool waits on.

- **Setting things up**: `apply_setup_health_fix`, `set_up_paging`, `add_to_on_call_policy`, `invite_people`, `set_how_to_reach_me`, `add_monitors_to_status_page`, `who_is_told`, whose Ask AI setup actions are not ported yet ([issue 15674](https://github.com/OneUptime/oneuptime/issues/15674))
- **Data Security**: `query_data_security_proposals`, `draft_data_security_rule`, `scrub_data_security_finding`, `judge_data_security_finding`, `change_data_security_issue`, `set_data_store_owners`, `save_data_security_rule`, `respond_on_data_store`, `fix_data_security_issue_with_ai`, `decide_data_security_proposal`, whose Ask AI Data Security actions are not ported yet ([issue 14516](https://github.com/OneUptime/oneuptime/issues/14516))

Every other tool this page names works.

## Verktøy for hendelseshåndtering

Ved siden av verktøyene for hver type post har serveren verktøy laget for å håndtere hendelser og varsler:

- **`acknowledge_incident`** / **`resolve_incident`**: flytt en hendelse til prosjektets tilstand Acknowledged eller Resolved, slik dashbordets knapp gjør
- **`acknowledge_alert`** / **`resolve_alert`**: det samme for varsler
- **`add_incident_note`**: legg til et notat på en hendelse med `visibility: "internal"` (bare de som kan se hendelsen, standard) eller `visibility: "public"` (publisert på statussiden). Markdown støttes
- **`add_alert_note`**: legg til et internt notat på et varsel

En typisk sløyfe: `list_incidents` → `acknowledge_incident` → undersøk med `list_logs` → `add_incident_note` (offentlig) → `resolve_incident`.

Verktøyet **`oneuptime_whoami`** returnerer prosjektet påloggingsdetaljene dine hører til (ID og navn). For en klient som logget inn, sier det også hvem den er logget inn som, og om den kan gjøre endringer. Det er et godt første kall for at en agent skal finne fotfeste, og siden opprettingsverktøy tar `projectId` fra påloggingsdetaljene, trenger agenten aldri å sende en prosjekt-ID.

Verktøyet **`get_setup_health`** sjekker hva som er feilkonfigurert eller mangler i prosjektet (monitorer uten vaktordning, ubekreftede varslingsmetoder, frakoblede sonder, statussider uten monitorer) og returnerer anbefalt løsning for hvert funn. Det endrer ingenting. It answers a client that signed in, as the Setup health page answers a member of the project, and refuses an API key.

Verktøyet **`oneuptime_call_read_tool`** kjører et hvilket som helst skrivebeskyttet prosjektverktøy funnet via `oneuptime_list_resources` — som `list_security_events`, `get_runbook` eller `get_data_table_lineage` — selv når det ikke er oppført direkte i standardverktøysettet `core`. Send inn `tool` og et valgfritt `arguments`-objekt. Det endrer ingenting og avviser skriveverktøy; koble til med `?toolsets=all` eller et domeneverktøysett for å kalle skriveverktøy utenfor `core`.

Verktøyet **`get_data_table_freshness`** forteller en agent om en tabell som Data Observability overvåker er fersk før den bruker dataene: fersk eller forsinket målt mot tabellens egen rytme, når den sist ble endret, de åpne varslene, og hvordan den siste kjøringen av hver pipeline som skriver den gikk. Oppgi `table` som `schema.table`, bare tabellens navn eller ID-en. Det endrer ingenting.

Verktøyet **`get_data_table_lineage`** forteller en agent hva en overvåket tabell er bygget fra og hva som er bygget fra den, før den endrer tabellen eller stoler på dataene: oppstrøms- og nedstrømstabellene som er forsinket, slettet, har åpne varsler eller der pipelinen feilet på siste kjøring, de nærmeste først, hver med hvor mange trinn unna den er, så resten, pipelinene som laster kildene dens utenfra, og BI-dashbordene som er bygget på den. Det går tre trinn i hver retning, eller opptil fem med `depth`. Oppgi `table` som for `get_data_table_freshness`. Det endrer ingenting.

Verktøyet **`oneuptime_move_in_list`** flytter en rad i en ordnet liste, for eksempel en alvorlighetsgrad, en hendelsestilstand eller en monitorstatus, til en annen rads plass, slik det å dra den i dashbordet gjør: radene imellom flytter seg én plass, og det svarer med hver rad der nummeret endret seg. Oppgi `resource` (for eksempel `Incident Severity`), radens `id` og `placeOfId`, ID-en til raden den tar plassen til. Å skrive en rads nummer med dens `update_`-verktøy plasserer bare den raden, ved siden av en rad som allerede har det nummeret.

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
- **`decide_data_security_proposal`**: **Godkjenn** eller **Skjul** på et forslag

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
