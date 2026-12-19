# MCP-server

OneUptimes MCP-server låter en AI-assistent arbeta direkt med ditt OneUptime-projekt. Anslut Claude, Cursor, VS Code med GitHub Copilot eller någon annan klient för Model Context Protocol (MCP), och be den titta på en incident, fråga efter loggar och spår, kvittera ett larm eller skapa en monitor: den anropar OneUptimes verktyg med dina behörigheter, eller med en API-nyckels.

:::cards
- [Ansluta en klient](#ansluta-en-klient): Ge klienten serverns adress och logga in.
- [Logga in med OneUptime](#logga-in-med-oneuptime): Vad en ansluten klient får göra, och hur du kopplar bort den.
- [Hämta din API-nyckel](#hämta-din-api-nyckel): För en agent som körs utan tillsyn.
- [Felsökning](#felsökning): Problem med inloggning, behörigheter och anslutning.
:::

Den här sidan handlar om AI-assistenter som ansluter till OneUptime. Om OneUptime AI i stället ska använda verktygen i andra MCP-servrar, till exempel AWS:s eller GitHubs, se [Externa MCP-servrar](/docs/ai/external-mcp-servers).

## Så fungerar det

MCP-servern är en del av varje OneUptime-instans, på `/mcp` på samma adress som instrumentpanelen, och använder transporten streamable HTTP. Det finns inget att installera.

- **OneUptime Cloud**: `https://oneuptime.com/mcp`
- **Självhostat**: `https://your-oneuptime-domain.com/mcp`

```mermaid title="Så når en klient ditt projekt"
flowchart TB
    C["Din MCP-klient:<br/>Claude,<br/>Cursor,<br/>VS Code"] -->|"HTTP till /mcp"| M["OneUptimes<br/>MCP-server"]
    M --> W{"Hur identifierar<br/>sig klienten?"}
    W -->|"den loggade in"| P["Som du, i<br/>projektet<br/>du valde"]
    W -->|"en API-nyckel"| K["Som nyckeln, i<br/>nyckelns<br/>projekt"]
    W -->|"inget av dem"| U["Bara verktyg för<br/>publika<br/>statussidor"]
    P --> A["OneUptimes API,<br/>med exakt de<br/>behörigheterna"]
    K --> A
```

Servern är tillståndslös: den utfärdar inga sessions-id:n och varje begäran står för sig själv, så den fungerar bakom lastbalanserare och med flera repliker.

## Vad verktygen täcker

- **Monitorer**: skapa och konfigurera monitorer, kontrollera deras status och gå igenom deras historik.
- **Incidenthantering**: skapa, kvittera och lösa incidenter, lägga till interna eller publika anteckningar och följa dem till lösning.
- **Larm**: kvittera och lösa larm, lägga till anteckningar och hantera larmens tillstånd och allvarlighetsgrader.
- **Team och jour**: hantera team och jourpolicyer.
- **Statussidor**: hantera statussidor och publicera meddelanden.
- **Schemalagt underhåll**: skapa och hantera underhållshändelser.
- **Telemetri**: fråga efter loggar, mätvärden, spår, undantag, monitorloggar, säkerhetshändelser med mera, endast läsning.

Det finns verktyg för att skapa, hämta, lista, uppdatera, ta bort och räkna för 68 sorters poster, verktyg för att lista och räkna för 9 sorters telemetri, och verktyg gjorda för incidenthantering. En sorts post utan något fält som du kan ändra när den väl har skapats, som en incidents koppling till ett larm, har inget verktyg för att uppdatera. Skrivskyddade verktyg har `readOnlyHint` och varje verktyg som ändrar något har `destructiveHint`, så att en klient själv kan köra skrivskyddade anrop och fråga dig före varje ändring. `openWorldHint` markerar verktygen som når utanför ditt projekt: verktygen för publika statussidor; de ändringar som visas på en statussida och skickas till dess prenumeranter, som en ny incident, en ändring av dess tillstånd eller en publik anteckning; inbjudningar, som mejlas till personer som ännu inte behöver vara med i ditt projekt; och de verktyg som skapar eller ändrar en monitor, ett datalager eller ett BI-verktyg, eftersom OneUptime sedan kontaktar adressen du anger. Ett misslyckat verktygsanrop kommer tillbaka som ett verktygsresultat (`isError: true`) med en `statusCode`, detaljerna och ett förslag, inte som ett fel i MCP-protokollet, så att agenten kan läsa felet och rätta sig själv. Som standard returnerar `tools/list` den utvalda `core`-verktygsuppsättningen (upp till 60 verktyg) så att IDE-klienter håller sig inom sina gränser; lägg till `?toolsets=core,incidents,monitors,telemetry` eller `?toolsets=all` för att välja vilka verktygsgrupper som listas. Datum- och färgfält godtar vanliga ISO-8601-strängar (`"2026-07-04T00:00:00Z"`) och hex-färger (`"#ff0000"`) utöver typade objekt.

## Innan du börjar

- En OneUptime-instans: OneUptime Cloud eller självhostad.
- En MCP-klient, till exempel Claude Code, Claude, VS Code med GitHub Copilot eller Cursor.
- Ett OneUptime-konto att logga in med, eller en OneUptime-API-nyckel för en agent som körs utan tillsyn. Verktygen för publika statussidor behöver inget av dem.
- På OneUptime Cloud Growth-planen eller högre: att ansluta en MCP-klient finns i samma planer som API-nycklar.

## Ansluta en klient

Ge klienten serverns adress och inget annat. Första gången den behöver dina data öppnar den OneUptime i din webbläsare så att du kan logga in (se [Logga in med OneUptime](#logga-in-med-oneuptime)). På en självhostad instans använder du `https://your-oneuptime-domain.com/mcp` i stället för `https://oneuptime.com/mcp`.

:::tabs
@tab Claude Code
```bash
claude mcp add --transport http oneuptime https://oneuptime.com/mcp
```
Kör sedan `/mcp` i Claude Code och välj **oneuptime** för att logga in.
@tab Claude
Öppna **Customize → Connectors** i Claude, välj **Add custom connector** och ange `https://oneuptime.com/mcp`. Claude ber dig logga in på OneUptime första gången den behöver dina data.
@tab VS Code
Lägg till det här i din MCP-konfiguration (se [VS Code med GitHub Copilot](#vs-code-med-github-copilot) för var den finns). VS Code öppnar OneUptime så att du kan logga in när du startar servern:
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
Öppna Inställningar > Appar och anslutningar i ChatGPT, välj Skapa och ange `https://oneuptime.com/mcp`. ChatGPT ber dig logga in i OneUptime första gången den behöver dina data.
@tab Codex CLI
```bash
codex mcp add oneuptime --url https://oneuptime.com/mcp
```
Kör sedan `codex mcp login oneuptime` för att logga in.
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

Alla andra klienter som stöder MCP-auktorisering fungerar på samma sätt: ge den adressen så upptäcker den allt annat själv. Se [Logga in (OAuth 2.1)](#logga-in-oauth-21) för protokollet.

Instrumentpanelen har också de här stegen, med instansens adress redan ifylld: **Projektinställningar → AI → MCP-server**. Och från vilken resurs som helst (en monitor, en incident, en statussida och så vidare) fäller du ut **Utvecklare** i dess sidomeny och väljer **AI-assistenter**: den sidan föreslår också prompter som nämner resursen och dess ID, så att assistenten hittar den direkt. För en resurs som MCP-servern ännu inte har verktyg för, till exempel en monitorgrupp, visar sidan hur en assistent som kan köra kommandon i stället kan arbeta med den via REST-API:t.

## Logga in med OneUptime

Det enklaste sättet att ansluta är att ge din MCP-klient serverns adress och inget annat. Första gången klienten behöver dina data öppnar den en OneUptime-sida i din webbläsare:

:::steps
1. Logga in på OneUptime, om du inte redan är inloggad.
2. Välj projektet som klienten ska arbeta i.
3. Välj **Läs- och skrivåtkomst** eller **Endast läsåtkomst**.
4. Klicka på **Godkänn**.
:::

Klienten agerar sedan som du i det projektet. Det finns ingen API-nyckel att skapa, kopiera eller rotera, och inget hemligt sparas i en konfigurationsfil.

Vad en ansluten klient kan göra:

- **Den har dina behörigheter, och aldrig fler.** Det dina team låter dig göra i projektet är det klienten kan göra. Om din roll ändras eller du lämnar projektet gäller det från klientens nästa begäran. Att lämna projektet kopplar också bort klienten: dess auktorisering tas bort, och du ansluter den igen om du går med i projektet på nytt.
- **Endast läsning betyder endast läsning.** En klient som är auktoriserad för endast läsning kan använda verktygen `get_`, `list_` och `count_`. Verktyg som skapar, uppdaterar, tar bort, kvitterar eller löser avvisas, av MCP-servern och av OneUptimes API bakom den. Du kan aldrig ge en klient mer åtkomst än den bad om.
- **Den gäller ett projekt.** För att använda ett andra projekt ansluter du klienten igen och väljer det projektet.
- **Den fungerar bara via MCP-servern.** Klientens åtkomsttoken godtas av MCP-slutpunkten och ingen annanstans. Den kan inte användas för att anropa OneUptimes REST-API direkt.
- **Instansadministratörer får ingen särbehandling.** En klient som en masteradmin har anslutit har det som personens team ger i projektet, inte åtkomst till hela instansen.

### Hantera anslutna klienter

Varje klient som anslutits genom inloggning listas på **Projektinställningar → AI → MCP-server**, under **Anslutna MCP-klienter**, med vem som anslöt den, vad den får göra och när den senast användes. Du ser de klienter du har anslutit; Projektägare och Projektadministratörer ser allas.

Klicka på **Koppla från** för att logga ut en klient. Den slutar fungera direkt.

En klient förblir ansluten så länge den används. En klient som inte har använts på 30 dagar måste logga in igen.

### Styra vem som kan ansluta klienter

Som standard kan alla projektmedlemmar ansluta en MCP-klient. För att hindra medlemmarna i ett team öppnar du teamets sida **Behörigheter**, öppnar **Fler inställningar** längst ned och lägger till behörigheten **Authorize MCP Client** under **Blockera behörigheter**. Klienter som de medlemmarna redan har anslutit slutar fungera direkt.

Om projektet kräver enkel inloggning loggar du in på projektet med SSO i din webbläsare innan du auktoriserar en klient. Klientens anslutning varar lika länge som den SSO-inloggningen; när den går ut, eller SSO-leverantören du loggade in med stängs av eller tas bort, ansluter du klienten igen.

På OneUptime Cloud finns anslutning av en MCP-klient i samma planer som API-nycklar (Growth och högre).

I Enterprise Edition registreras varje ändring som en ansluten klient gör i granskningsloggen under personen som anslöt den, med klientens namn. Ändringar gjorda med en API-nyckel visar nyckelns namn.

## Hämta din API-nyckel

Använd en API-nyckel för en agent som körs utan tillsyn, till exempel ett schemalagt jobb eller en CI-pipeline, där ingen finns på plats för att logga in.

:::steps
### Skapa nyckeln

Gå till **Projektinställningar → Avancerad → API-nycklar** och klicka på **Skapa API-nyckel**. Ge den ett namn, till exempel "MCP Server".

### Välj vad den får göra

Under **Åtkomst** väljer du **Tittare** för en agent som bara läser, eller **Projektadministratör** för en som också skapar, uppdaterar och tar bort (se [Behörigheter för API-nycklar](#behörigheter-för-api-nycklar)).

### Kopiera nyckeln

Klicka på **Skapa API-nyckel**. OneUptime visar nyckeln en gång, i dialogrutan **Kopiera din API-nyckel**: kopiera den innan du trycker på **Klar**.
:::

API-nycklar hör till ett projekt: MCP-servern tar projektet från nyckeln, så att skapandeverktyg aldrig behöver ett `projectId`-argument.

> [!WARNING]
> Ge aldrig en AI-agent en masternyckel. En OneUptime-master-API-nyckel godtas också i den här headern och ger administratörsåtkomst till hela instansen. Använd alltid en projekt-API-nyckel med det minsta agenten behöver: en skrivskyddad nyckel räcker för alla verktygen `get_`, `list_` och `count_`.

## Ansluta med en API-nyckel

Skicka nyckeln i headern `x-api-key`. En begäran som har med sig en API-nyckel ombeds aldrig att logga in. På en självhostad instans använder du din egen domän i stället för `oneuptime.com`.

:::tabs
@tab Claude Code
```bash
claude mcp add --transport http oneuptime https://oneuptime.com/mcp --header "x-api-key: your-api-key-here"
```
@tab Claude Desktop
Lägg till det här i `claude_desktop_config.json`, i `~/Library/Application Support/Claude/` på macOS, `%APPDATA%\Claude\` på Windows eller `~/.config/Claude/` på Linux:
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
Indatavariabeln med `"password": true` frågar efter nyckeln när servern startar, i stället för att spara den i klartext:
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

VS Code 1.99 och senare stöder MCP-servrar direkt i GitHub Copilot Chat.

:::steps
### Kontrollera vad du behöver

VS Code 1.99 eller senare, med tillägget GitHub Copilot installerat och inloggat, och GitHub Copilot Chat påslaget.

### Öppna MCP-konfigurationen

Tryck på `Ctrl+Shift+P` (`Cmd+Shift+P` på macOS), skriv "MCP: Open User Configuration" och tryck på Enter. Det öppnar, eller skapar, filen `mcp.json`. För bara en arbetsyta skapar du i stället `.vscode/mcp.json` i den.

### Lägg till OneUptime

Klistra in VS Code-konfigurationen ovan: den utan nyckel för att logga in, eller den med en API-nyckel.

### Starta servern

Tryck på `Ctrl+Shift+P` (`Cmd+Shift+P` på macOS), skriv "MCP: List Servers" och välj **oneuptime** för att starta den. VS Code ber dig första gången att lita på servern, och sedan att logga in eller ange din API-nyckel.

### Fråga Copilot

Öppna GitHub Copilot Chat i agentläge och fråga till exempel "Vilka monitorer har jag i OneUptime?", "Visa de senaste incidenterna" eller "Skapa en ny monitor för https://example.com".
:::

## Autentisering

MCP-servern fungerar på tre sätt.

### Publika verktyg (ingen autentisering krävs)

Utan en API-nyckel eller en inloggning kan en klient använda de publika verktygen:

- **`oneuptime_help`**: hjälp och vägledning om OneUptimes MCP-verktyg
- **`oneuptime_list_resources`**: resurserna och vad du kan göra med var och en
- **`oneuptime_describe_resource`**: en resurs fält och hur du filtrerar, sorterar och väljer på dem
- **`search_docs`**: sök i OneUptimes inbyggda dokumentation
- **`read_docs`**: läs en dokumentationssida i fullständig Markdown
- **`get_public_status_page_overview`**: översikten för en publik statussida
- **`get_public_status_page_incidents`**: incidenterna på en publik statussida
- **`get_public_status_page_scheduled_maintenance`**: dess underhållshändelser
- **`get_public_status_page_announcements`**: dess meddelanden

Verktygen för publika statussidor tar en statussidas ID (ett UUID) eller dess domännamn. För att bara använda dem ansluter du med adressen och utan inloggningsuppgifter:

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

En statussidas ägare kan stänga av MCP-åtkomst för den sidan: på statussidan öppnar du **Delning och rapporter** i avsnittet **Avancerad** i dess sidomeny, öppnar fliken **MCP** och stänger av **Aktivera MCP-server**. Brytaren sparas så snart den slås om. MCP-åtkomst är på som standard. Så länge den är av returnerar de fyra verktygen `get_public_status_page_*` ett fel för den statussidan; statussidans webbplats, dess RSS-flöde och dess publika JSON-API påverkas inte, och de statussideverktyg som kräver inloggning (`get_status_page`, `list_status_pages` och så vidare) fortsätter att fungera för sidans eget projekt.

### Logga in (OAuth 2.1)

Alla andra verktyg måste veta vem som anropar. En klient som inte skickar några inloggningsuppgifter och anropar ett av dem får `401 Unauthorized` med en `WWW-Authenticate`-header som pekar på serverns metadata för skyddad resurs. Det är signalen som en MCP-klient reagerar på för att logga in dig; `initialize`, `tools/list` och de publika verktygen ber aldrig om det.

Servern implementerar [MCP-auktoriseringsspecifikationen](https://modelcontextprotocol.io/specification/latest/basic/authorization):

- **Flöde**: OAuth 2.1 authorization code med PKCE (bara `S256`). Åtkomsttoken skickas som `Authorization: Bearer`.
- **Identifiering**: metadata för skyddad resurs (RFC 9728) och metadata för auktoriseringsserver (RFC 8414). Utfärdaren och resursen är båda `https://<host>/mcp`.
- **Klientidentitet**: ett Client ID Metadata Document (klient-ID:t är en `https`-URL som servern hämtar), eller dynamisk klientregistrering (RFC 7591). Ingen klient behöver registreras av en administratör.
- **Omfattningar**: `mcp:read` för verktygen `get_`, `list_` och `count_`; `mcp:write` lägger till alla verktyg som ändrar något och inkluderar `mcp:read`. En skrivskyddad token som anropar ett skrivverktyg får `403` med `error="insufficient_scope"`.
- **Tokenlivslängd**: en åtkomsttoken gäller en timme. En uppdateringstoken gäller 30 dagar och byts ut varje gång den används; att använda en uppdateringstoken som redan har bytts ut avslutar anslutningen.
- **Resursindikatorer** (RFC 8707): en token utfärdas för `https://<host>/mcp` och godtas ingen annanstans.
- **Återkallelse** (RFC 7009): att återkalla någon av de två token avslutar anslutningen.

### API-nyckel

En agent som körs utan tillsyn skickar en OneUptime-API-nyckel i en av de här headerna:

- `x-api-key`: din OneUptime-API-nyckel
- `Authorization`: en bearer-token med din API-nyckel (t.ex. `Bearer your-api-key-here`)

Schemat `Bearer` skiljer inte mellan versaler och gemener. En begäran som har med sig en API-nyckel ombeds aldrig att logga in.

På OneUptime Cloud fungerar API-nycklar bara medan projektet är på **Growth** eller högre. Under det svarar alla verktyg som behöver nyckeln med `402` och ett meddelande som nämner planen, och agenten får veta att inte försöka igen. Inget tas bort: nyckeln fungerar igen som den är så snart projektet är tillbaka på Growth, utan att något behöver anslutas på nytt. En klient som anslutits genom inloggning agerar som en person och fortsätter att fungera ([API-nycklar och SCIM under sin plan](/docs/api-reference/api-reference#api-nycklar-och-scim-under-sin-plan)).

## Tillgängliga slutpunkter

| Slutpunkt | Metod | Beskrivning |
| --- | --- | --- |
| `/mcp` | POST | JSON-RPC-begäranden för verktygsanrop och andra åtgärder |
| `/mcp` | GET | Utan en SSE-`Accept`-header: en kort JSON-beskrivning av servern. Med en: `405`, eftersom den tillståndslösa servern inte erbjuder någon fristående SSE-ström (klienter som följer specifikationen fortsätter utan den) |
| `/mcp` | DELETE | Gör ingenting: servern är tillståndslös, så det finns ingen session att avsluta |
| `/mcp/health` | GET | Hälsokontroll |
| `/mcp/tools` | GET | Listan över verktyg, som vanlig REST |

MCP-klienter som loggar in använder också OAuth-slutpunkterna nedan. En klient hittar dem själv; de listas för den som skriver en klient eller sätter upp en proxy.

| Slutpunkt | Metod | Beskrivning |
| --- | --- | --- |
| `/mcp/.well-known/oauth-protected-resource` | GET | Metadata för skyddad resurs (RFC 9728). Även på `/.well-known/oauth-protected-resource/mcp` |
| `/.well-known/oauth-authorization-server/mcp` | GET | Metadata för auktoriseringsserver (RFC 8414). Även på `/mcp/.well-known/oauth-authorization-server` |
| `/mcp/oauth/authorize` | GET | Auktoriseringsslutpunkt: dit klienten skickar din webbläsare för att logga in |
| `/mcp/oauth/token` | POST | Tokenslutpunkt: växlar in en auktoriseringskod eller en uppdateringstoken |
| `/mcp/oauth/register` | POST | Dynamisk klientregistrering (RFC 7591) |
| `/mcp/oauth/revoke` | POST | Återkallelse av token (RFC 7009) |

För att kontrollera att servern körs, och lista dess verktyg:

```bash
curl https://oneuptime.com/mcp/health
curl https://oneuptime.com/mcp/tools
```

## Tools not available yet

This server does not offer the following tools of OneUptime's MCP server yet. They are not listed, and a client that calls one by name is told that nothing was done and which issue tracks what the tool waits on.

- **Setting things up**: `apply_setup_health_fix`, `set_up_paging`, `add_to_on_call_policy`, `invite_people`, `set_how_to_reach_me`, `add_monitors_to_status_page`, `who_is_told`, whose Ask AI setup actions are not ported yet ([issue 15674](https://github.com/OneUptime/oneuptime/issues/15674))
- **Data Security**: `query_data_security_proposals`, `draft_data_security_rule`, `scrub_data_security_finding`, `judge_data_security_finding`, `change_data_security_issue`, `set_data_store_owners`, `save_data_security_rule`, `respond_on_data_store`, `fix_data_security_issue_with_ai`, `decide_data_security_proposal`, whose Ask AI Data Security actions are not ported yet ([issue 14516](https://github.com/OneUptime/oneuptime/issues/14516))

Every other tool this page names works.

## Verktyg för incidenthantering

Utöver verktygen för varje sorts post har servern verktyg gjorda för att hantera incidenter och larm:

- **`acknowledge_incident`** / **`resolve_incident`**: flytta en incident till projektets tillstånd Acknowledged eller Resolved, som instrumentpanelens knapp gör
- **`acknowledge_alert`** / **`resolve_alert`**: samma sak för larm
- **`add_incident_note`**: lägg till en anteckning på en incident med `visibility: "internal"` (bara de som kan se incidenten, standard) eller `visibility: "public"` (publicerad på statussidan). Markdown stöds
- **`add_alert_note`**: lägg till en intern anteckning på ett larm

En typisk slinga: `list_incidents` → `acknowledge_incident` → undersök med `list_logs` → `add_incident_note` (publik) → `resolve_incident`.

Verktyget **`oneuptime_whoami`** returnerar projektet som dina inloggningsuppgifter hör till (dess ID och namn). För en klient som loggade in säger det också vem den är inloggad som och om den får göra ändringar. Det är ett bra första anrop för att en agent ska orientera sig, och eftersom skapandeverktyg tar `projectId` från inloggningsuppgifterna behöver agenten aldrig skicka ett projekt-ID.

Verktyget **`get_setup_health`** kontrollerar vad som är felkonfigurerat eller saknas i projektet (monitorer utan jourpolicy, overifierade aviseringsmetoder, frånkopplade sonder, statussidor utan monitorer) och returnerar den rekommenderade åtgärden för varje fynd. Det ändrar ingenting. It answers a client that signed in, as the Setup health page answers a member of the project, and refuses an API key.

Verktyget **`oneuptime_call_read_tool`** kör valfritt skrivskyddat projektverktyg som hittas via `oneuptime_list_resources` — som `list_security_events`, `get_runbook` eller `get_data_table_lineage` — även när det inte listas direkt i standarduppsättningen `core`. Skicka `tool` och ett valfritt `arguments`-objekt. Det ändrar ingenting och avvisar skrivverktyg; anslut med `?toolsets=all` eller en domänuppsättning för att anropa skrivverktyg utanför `core`.

Verktyget **`get_data_table_freshness`** talar om för en agent om en tabell som Data Observability bevakar är färsk innan den använder datan: färsk eller sen mätt mot tabellens egen rytm, när den senast ändrades, dess öppna larm och hur den senaste körningen av varje pipeline som skriver den gick. Ange `table` som `schema.table`, bara tabellens namn eller dess ID. Det ändrar ingenting.

Verktyget **`get_data_table_lineage`** talar om för en agent vad en övervakad tabell byggs av och vad som byggs av den, innan den ändrar tabellen eller litar på datan: de uppströms och nedströms tabeller som är sena, borttagna, har öppna larm eller vars pipeline misslyckades vid sin senaste körning, de närmaste först, var och en med hur många steg bort den är, sedan resten, de pipelines som laddar dess källor utifrån och de BI-instrumentpaneler som byggs på den. Det går tre steg åt varje håll, eller upp till fem med `depth`. Ange `table` som för `get_data_table_freshness`. Det ändrar ingenting.

Verktyget **`oneuptime_move_in_list`** flyttar en rad i en ordnad lista, till exempel en allvarlighetsgrad, en incidentstatus eller en monitorstatus, till en annan rads plats, som när du drar den i instrumentpanelen: raderna emellan flyttar sig en plats, och det svarar med varje rad vars nummer ändrades. Ange `resource` (till exempel `Incident Severity`), radens `id` och `placeOfId`, ID:t för raden vars plats den tar. Att skriva en rads nummer med dess `update_`-verktyg placerar bara den raden, bredvid varje rad som redan har det numret.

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

## Verktyg för att ställa in saker

Servern har också Fråga AI:s inställningsåtgärder, ett anrop var: det du ställer in, i stället för en post i taget. Var och en skapar de poster som Fråga AI och de guidade inställningarna skapar för samma svar, med samma kontroller:

- **`set_up_website_monitoring`**: en monitor för en webbplats eller ett API på en adress, som öppnar en incident när adressen inte svarar eller svarar med ett fel. Den är din, och en adress som en monitor redan kontrollerar får ingen andra
- **`set_up_service_monitor`**: en av de monitorer som den guidade inställningen för telemetri rekommenderar för en tjänst som skickar telemetri: för misslyckade förfrågningar, långsamma förfrågningar, ohanterade undantag eller en ökning av felloggar. Den öppnar ett larm för ditt team, och en monitor som tjänsten redan har får ingen andra
- **`set_up_paging`**: i ett projekt som ännu inte larmar någon, dess första jourpolicy, som larmar dig och de personer och team du nämner vid varje ny incident och varje nytt larm
- **`add_to_on_call_policy`**: medlemmar och team som läggs till i en jourpolicy som projektet har, på en av dess nivåer eller som en ny nivå som larmar dem när ingen kvitterar. Den som en nivå redan larmar läggs inte till två gånger. Den som är inbjuden men inte har gått med än läggs till med adressen inbjudan gick till, och larmas när de har gått med. En adress utan inbjudan till projektet läggs inte till
- **`invite_people`**: personer som bjuds in till projektet via e-post. Var och en får ett inbjudningsmejl i ditt namn, och en adress som redan finns i projektet bjuds inte in igen. De larmas först när de har gått med, och `add_to_on_call_policy` kan lägga till dem i en jourpolicy med deras adress innan dess
- **`set_how_to_reach_me`**: hur larm når dig, till exempel ett sms direkt och ett samtal efter fem minuter. Den ersätter dina inställningar i Så når man mig och använder bara de metoder du har verifierat. Ett nummer för SMS eller samtal som en administratör har lagt till åt dig räknas här som verifierat om din server skickar larm till det innan du verifierar det
- **`publish_status_page`**: en offentlig statussida som visar de monitorer du nämner
- **`add_monitors_to_status_page`**: monitorer som läggs på en statussida som projektet har
- **`who_is_told`**: vem som får veta när en monitor ligger nere, och vad som skulle hindra att någon nås. Den ändrar ingenting

De agerar som du, inloggad med OAuth: en API-nyckel för ett projekt kan inte använda de åtta som skapar något. Din klient frågar dig före var och en av dem, och dess svar säger vad som skapades. Det som saknas, till exempel en behörighet, en adress eller plats i abonnemanget, sägs innan något skapas.

## Verktyg för Datasäkerhet

Servern har också [Fråga AI:s åtgärder för Datasäkerhet](/docs/data-security/integrations#fråga-ai), ett anrop var. Var och en gör exakt den ändring som dess knapp gör i Datasäkerhet, som du och med dina behörigheter, efter samma kontroller:

- **`query_data_security_proposals`**: det som OneUptime AI föreslår och som väntar på en person, de mest riskabla först. Med `which: "data-types"` de datatyper det har hittat som genomsökningar ännu inte letar efter: namn, kategori och känslighet för var och en, hur den bevisades och datalagren och fälten den finns i, aldrig ett värde. Den ändrar ingenting
- **`draft_data_security_rule`**: en hemvist-, ägar- eller etikettregel skriven utifrån en mening, som ”personuppgifter från EU måste stanna i EU”, med de datalager den träffar i dag. Den ändrar ingenting
- **`scrub_data_security_finding`**: **Rensa** för ett fynd i telemetrin
- **`judge_data_security_finding`**: **Bekräfta**, eller **Inte känsligt** med en motivering, och detsamma för liknande fynd
- **`change_data_security_issue`**: **Öppna igen**, **Tilldela**, **Acceptera risk** eller **Inte ett problem**
- **`set_data_store_owners`**: ett datalagers ägare, tillagda eller borttagna
- **`save_data_security_rule`**: en regel som `draft_data_security_rule` har skrivit
- **`respond_on_data_store`**: en responsåtgärd via datalagrets molnanslutning, som **Blockera offentlig åtkomst**
- **`fix_data_security_issue_with_ai`**: **Åtgärda med AI**, en pull request som någon granskar och slår ihop
- **`decide_data_security_proposal`**: **Godkänn** eller **Dölj** för ett förslag

Fråga AI frågar en person före några av dessa i alla lägen, på ett kort som säger vad som ändras, vad som slutar fungera och vad det kostar: att reagera på ett datalager, **Inte känsligt**, **Acceptera risk**, **Inte ett problem**, att ändra ett datalagers ägare, att spara en regel, att besluta om ett förslag, en rensning som något läser, och **Bekräfta** i ett projekt som larmar någon vid ett kritiskt problem. Den här servern kan inte visa dig det kortet, så den avvisar dem, säger varför och nämner sidan i OneUptime där du gör ändringen. Ingenting körs någonsin utan det.

Samma sak gäller verktygen för att skapa, uppdatera och ta bort, för en klient som är inloggad med OAuth lika väl som för en API-nyckel, oavsett dess behörigheter: En skrivning som gör en av de ändringarna avvisas med samma ord, och svaret nämner samma sida. `update_data_security_issue` sätter inte `status` till `Accepted` eller `Not an issue`, `update_data_store_finding` slår inte på `isSuppressed`, och inte heller `isConfirmed` där någon larmas vid ett kritiskt problem, och `create_residency_rule` sparar ingen regel. De gör inte heller det som OneUptime AI frågar en person om först, oavsett vad dess regler säger: en datatyp som stängs av i `disabledDataTypeIds`, en plats som utesluts från ett datalagers genomsökningar i `scanExclusions`, eller ett steg i en säkerhetsplaybook som begränsar ett hot eller reagerar på ett datalager utan att någon har godkänt det. Och `update_label` byter inte namn på en etikett som säger produktion, till exempel `Production` eller `env: prod`, till ett namn som inte gör det, och `delete_label` tar inte bort någon sådan: En sådan etikett håller molnresurserna den sitter på borta från scheman utanför arbetstid och från AI-regler som agerar utan att fråga, och avvisningen nämner **Projektinställningar → Grundläggande → Etiketter**, där du gör ändringen.

Alla andra skrivningar görs som tidigare: ett problem som öppnas igen, tilldelas eller löses, ett fynd som markeras som känsligt igen, en regel som byter namn eller stängs av, en datatyp som slås på igen, varje annan etikett som byter namn eller tas bort. `oneuptime_describe_resource` säger vilka skrivningar för en resurs som avvisas, och agenten får veta att inte försöka igen med någon av dem och inte heller göra den på ett annat sätt.

De andra agerar som du, inloggad med OAuth: En projekt-API-nyckel kan inte använda dem och använder bara de två som inte ändrar något. På en egen server lämnar `MCP_READ_ONLY=true` bara kvar verktygen som inte ändrar något, och `MCP_ALLOW_DESTRUCTIVE=false` avvisar att ta bort ett datalagers ägare, vilket raderar dem.

## Fråga efter telemetri

Loggar, mätvärden, spår (spans), undantag, monitorloggar och de andra sorterna av telemetri finns som skrivskyddade verktyg `list_` och `count_` (`list_logs`, `list_metrics`, `list_spans`, `list_exception_instances`, `list_monitor_logs` och deras `count_`-tvillingar). Telemetri kommer in via OpenTelemetry, så det finns inga skapandeverktyg.

Fråga alltid efter telemetri med ett tidsintervall. Ett frågefält tar ett värde, eller ett operatorobjekt:

```json
{
  "query": {
    "time": { "_type": "GreaterThan", "value": "2026-07-04T00:00:00.000Z" }
  },
  "sort": { "time": "DESC" },
  "limit": 50
}
```

Operatorerna är `EqualTo`, `NotEqual`, `IsNull`, `NotNull`, `EqualToOrNull`, `GreaterThan`, `LessThan`, `GreaterThanOrEqual`, `LessThanOrEqual`, `InBetween`, `Search` och `Includes`. Sorteringsvärden är `"ASC"` eller `"DESC"`.

Verktygen `list_` och `count_` tar vilket fält som helst, så att listan över verktyg är liten nog för att en klient ska kunna läsa in den på en gång. För att se en resurs fält, vad varje fält betyder och vilka operatorer det tar anropar en agent `oneuptime_describe_resource` med resursen eller ett av dess verktyg, till exempel `Incident` eller `list_incidents`.

De andra `list_`-verktygen, för incidenter, monitorer och alla andra sorters poster, sorterar som API:et gör: ett fält tar en riktning, eller `{ "direction": "DESC", "nulls": "LAST" }` för att sätta posterna utan värde i det sist, och en relation till en post sorterar efter ett fält i posten den namnger, som i `{ "incidentSeverity": { "order": "ASC" } }`. `oneuptime_describe_resource` markerar varje sådan relation med `sort` och namnger fälten den sorterar efter under `sortBy`.

## Fältval och sidindelning

Verktygen `get_` och `list_` tar en valfri `select`-array med fältnamn. Som standard returneras alla läsbara fält utom de tunga (JSON, mycket lång text och HTML-kolumner), som måste begäras i `select`. Ett tillstånd, en status eller en allvarlighetsgrad kommer tillbaka med sitt namn bredvid sitt ID: en incidents `currentIncidentState` som `{"_id": ..., "name": "Resolved", "isResolvedState": true}`, dess `incidentSeverity` med sitt `name`, ett larms tillstånd och allvarlighetsgrad på samma sätt, och en monitors `currentMonitorStatus` med om den är i drift eller offline. Så kan en agent med enbart `list_incidents` avgöra vilka incidenter som fortfarande är öppna och hur allvarlig var och en är.

Listverktyg bläddrar med `limit` (10 som standard, högst 100) och `skip`, och varje listsvar säger exakt vad det returnerade:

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

## Användningsexempel

### Vardagliga frågor

```text
"What's the current status of all my monitors?"
"Show me incidents from the last 24 hours"
"List the teams in this project"
"Show me our on-call policies"
```

### Monitorer och incidenter

```text
"Create a new website monitor for https://example.com that checks every 5 minutes"
"Set up an API monitor for https://api.example.com/health with a 30-second timeout"
"Disable the monitor for staging.example.com while we're doing maintenance"
"Create a high-priority incident for the database outage affecting user authentication"
"Add a note to incident #123 saying 'Database connection restored, monitoring for stability'"
"Mark incident #456 as resolved"
```

### Statussidor

```text
"Update our status page to show 'Investigating Payment Issues' for the payment service"
"Create a status page announcement about scheduled maintenance this weekend"
```

### Frågor mot publika statussidor (ingen API-nyckel krävs)

De här fungerar utan inloggningsuppgifter, med enbart verktygen för publika statussidor:

```text
"What's the current status of status.example.com?"
"Show me recent incidents from the OneUptime status page"
"Are there any maintenance events on status.acme.com?"
"Get the latest announcements from my public status page with ID abc123-..."
```

### Flera steg på en gång

```text
"Create a scheduled maintenance window for Saturday 2-4 AM, disable all monitors for api.example.com during that time, and update the status page"
"Show me all monitors that have been down in the last hour, create incidents for any that don't already have one"
```

## Behörigheter för API-nycklar

| Vad agenten gör | Välj under **Åtkomst** |
| --- | --- |
| Läser bara | **Tittare**, eller lägg till läsbehörigheter på nyckelns sida |
| Skapar, uppdaterar och tar också bort | **Projektadministratör**, eller lägg till rollen Projektadministratör på nyckelns sida |

Ge varje nyckel det minsta den behöver, rotera nycklar regelbundet, ha en separat nyckel för varje miljö och håll koll på vad varje nyckel gör i OneUptime.

## Konfiguration vid självhosting

Inloggning fungerar direkt på en självhostad instans. Två inställningar ändrar det:

| Miljövariabel | Helm-värde | Vad den gör |
| --- | --- | --- |
| `DISABLE_MCP_OAUTH` | `mcpOAuth.disabled` | Sätt till `true` för att stänga av inloggning. OAuth-slutpunkterna tillhandahålls inte längre och MCP-servern godtar bara API-nycklar. Inget tas bort; anslutna klienter fungerar igen när den slås på igen. |
| `DISABLE_MCP_OAUTH_CLIENT_ID_METADATA_DOCUMENTS` | `mcpOAuth.disableClientIdMetadataDocuments` | Sätt till `true` på en instans som inte kan nå internet. En klient kan identifiera sig med en URL som OneUptime hämtar; med den här inställningen registrerar klienter sig i stället direkt hos din instans, vilket inte kräver någon utgående begäran. |

Om du kör en egen omvänd proxy framför OneUptime vidarebefordrar du `/.well-known/oauth-protected-resource` och `/.well-known/oauth-authorization-server` (och allt under dem) till OneUptime tillsammans med `/mcp`. Den medföljande ingressen gör det redan.

Servern bygger varje OAuth-URL utifrån inställningarna `HOST` och `HTTP_PROTOCOL`, så de måste stämma med adressen som folk använder för att nå din instans.

## Felsökning

### Problem med inloggning

- **Klienten ber mig aldrig att logga in**: klienten kanske inte stöder MCP-auktorisering, eller så är den konfigurerad med en API-nyckelheader, som har företräde. Ta bort headern för att logga in i stället.
- **Mitt projekt är gråat på auktoriseringssidan**: sidan säger varför bredvid projektnamnet: projektets plan omfattar inte anslutning av MCP-klienter, projektet kräver SSO och den här webbläsaren har inte loggat in på det med SSO, eller ditt team är blockerat från att ansluta klienter.
- **Ett verktyg avvisas som "read-only"**: klienten auktoriserades för endast läsning. Anslut den igen och välj **Läs- och skrivåtkomst**.
- **Klienten slutade fungera**: den kopplades bort, användes inte på 30 dagar, du togs bort från projektet, eller projektets SSO-inloggning gick ut eller dess leverantör stängdes av. Anslut den igen.
- **Självhostat - klienten säger att den inte hittar auktoriseringsservern**: kontrollera att `HOST` och `HTTP_PROTOCOL` stämmer med din publika adress, och att din proxy vidarebefordrar sökvägarna `/.well-known/oauth-*`.

### Behörighetsfel

API-nyckeln, eller för en klient som loggade in ditt eget konto, behöver rätt behörigheter: läsåtkomst för att lista poster, skrivåtkomst för att skapa och uppdatera dem och borttagningsåtkomst för att ta bort dem.

### Anslutningsproblem

Kontrollera att OneUptime-adressen är rätt och nåbar, att API-nyckeln är giltig och att hälsoslutpunkten svarar (se [Tillgängliga slutpunkter](#tillgängliga-slutpunkter)).

### Ogiltig API-nyckel

- Kontrollera API-nyckeln i dina OneUptime-inställningar, utan extra mellanslag eller tecken
- Kontrollera att nyckeln inte har gått ut
- På OneUptime Cloud betyder en `402` som säger att API-nycklar kräver Growth-planen att projektet ligger under den: uppgradera projektet under **Projektinställningar → Fakturering och fakturor → Fakturering**, så fungerar samma nyckel igen

### Sessionsfel

MCP-servern är tillståndslös: den varken utfärdar eller spårar sessions-id:n, så varje begäran fungerar mot vilken replik som helst. En klient som skickar en `mcp-session-id`-header från en äldre serverversion kan utelämna den; den ignoreras. Uppdatera en äldre klientkonfiguration som förväntar sig att servern returnerar ett sessions-id.

## Tillgängliga resurser

| Område | Poster med verktyg för att skapa, hämta, lista, uppdatera, ta bort och räkna |
| --- | --- |
| Övervakning | Monitor, Monitor Status, Monitor Status Event |
| Incidenter | Incident, Incident State, Incident Severity, Incident State Timeline, Incident Public Note, Incident Internal Note, Incident Alert, Postmortem Action Item, Postmortem Comment, Postmortem Status, Postmortem Version |
| Larm | Alert, Alert State, Alert Severity, Alert State Timeline, Alert Internal Note |
| Statussidor | Status Page, Status Page Announcement |
| Schemalagt underhåll | Maintenance Event, Scheduled Maintenance State, Scheduled Maintenance State Timeline |
| Team och jour | Team, On-Call Policy, On-Call Schedule |
| Etiketter | Label |
| Tjänster, SLO:er och värdar | Service, Service Level Objective, Host |
| Arbetsflöden och runbooks | Workflow, Runbook |
| Säkerhet | Security Case, Security Case Evidence, Security Case Note, Security Case Priority, Security Case Status, Security Case Task, Security Detection, Security Playbook |
| Datasäkerhet | Data Store, Data Store Finding, Data Store Access Entry, Data Security Identity, Data Flow, Data Security Issue, Data Security Scan, Data Security Setting, Check Setting, Compliance Setting, Custom Data Type, Residency Rule |
| Dataobserverbarhet | Data Asset, Data Check, Data Observability Setting, Data Pipeline, Data Product, Data Reconciliation, BI Tool, BI Dashboard, Warehouse Job |
| Moln | Cloud Budget, Cloud Cost Group, Cloud Cost Line Item, Cloud Cost Report, Cloud Cost View, Required Tag |

| Område | Telemetri med bara verktyg för att lista och räkna |
| --- | --- |
| Observerbarhet | Log, Metric, Span, Exception Instance, Monitor Log |
| Säkerhet | Security Event, Threat Intel Indicator |
| Ändringar och kostnader | Change Event, Kubernetes Cost Allocation |

Verktygen namnges i snake case: `create_incident`, `get_incident`, `list_incidents`, `update_incident`, `delete_incident` och `count_incidents`, eller `list_logs` och `count_spans` för telemetri. `create_incident` och `create_alert` tar också `ownerUsers` och `ownerTeams`: id:n för de användare och team som äger posten från början och som får veta att den skapats.

## Nästa steg

:::cards
- [Fråga AI](/docs/ai/ask-ai): Fråga i stället om ditt projekt inne i OneUptime.
- [OneUptimes API-referens](/docs/api-reference/api-reference): REST-API:t bakom varje verktyg.
- [Behörigheter](/docs/permissions/index): Vad en roll, ett team eller en API-nyckel får göra.
:::
