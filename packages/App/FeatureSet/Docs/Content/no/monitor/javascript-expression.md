# JavaScript-uttrykk

Et kriteriefilter **JavaScript-uttrykk** avgjør med én linje JavaScript i stedet for en fast sammenligning om en monitors kriterium er oppfylt. Bruk det når de innebygde filtrene ikke kan uttrykke betingelsen — et felt dypt inne i et JSON-svar, to verdier som sammenlignes med hverandre, eller flere sjekker kombinert med `&&` og `||`.

:::cards
- [Slik fungerer det](#slik-fungerer-det): Plassholderne fylles inn, deretter kjører uttrykket.
- [Variabler](#variabler-etter-monitortype): Hva hver monitortype gir deg.
- [Eksempler](#eksempler): Uttrykk for API-er, innkommende forespørsler og databaser.
- [Regler for anførselstegn](#regler-for-anførselstegn): Feilen nesten alle gjør.
:::

## Slik fungerer det

Før uttrykket kjører, erstattes hver plassholder `{{variable}}` i det med verdien fra monitorens siste sjekk — som ren tekst. Resultatet kjøres deretter som JavaScript. Hvis det gir en sann verdi (truthy), samsvarer filteret; alt annet, også en feil, betyr at det ikke samsvarer.

```mermaid title="Fra en sjekk til et filter som samsvarer"
flowchart TB
    check["Resultatet av sjekken"] --> fill["Fyll inn plassholderne som tekst"]
    fill --> run["Kjør uttrykket"]
    run --> result{"Truthy?"}
    result -->|Ja| match["Filteret samsvarer"]
    result -->|"Nei, eller en feil"| nomatch["Filteret samsvarer ikke"]
```

En plassholder står for verdien sin. I anførselstegn blir den en del av strengen; uten anførselstegn er den selve verdien, for eksempel et tall eller en boolsk verdi — se [Regler for anførselstegn](#regler-for-anførselstegn). Uttrykk kjører på OneUptime-serveren, i en isolert sandkasse.

## Legg til et filter av typen JavaScript-uttrykk

:::steps
### Åpne kriteriene

Åpne **Konfigurasjon → Kriterier** på monitoren, og klikk på **Rediger kriterier**, eller bruk trinnet **Kriterier** i **Opprett monitor**. Arbeid i kriteriet du vil endre, eller klikk på **Legg til kriterier** for et nytt.

### Legg til et filter

Klikk på **Legg til filter** under **Filtre**, og sett **Filtertype** til **JavaScript-uttrykk**. **Filtervilkår** er **Evalueres til sann**.

### Skriv uttrykket

Skriv inn uttrykket i **Verdi**, med [variablene for monitorens type](#variabler-etter-monitortype). Lenken under filteret, **Read documentation for using JavaScript expressions here.**, åpner denne siden.

### Lagre

Lagre monitoren. Filteret evalueres ved monitorens neste sjekk.
:::

## Variabler etter monitortype

JavaScript-uttrykk tilbys for monitorer av typen Website, API, Innkommende forespørsel, Innkommende e-post, SQL-spørring og Databasehelse.

### Nettsted- og API-monitorer

| Variabel | Beskrivelse | Type |
| --- | --- | --- |
| `responseBody` | Svarets brødtekst. Hvis brødteksten er JSON, tolkes den; ellers, for eksempel for HTML eller XML, er den en streng. | `string` eller `JSON` |
| `responseHeaders` | Svarets hoder, med navn i små bokstaver. | `Dictionary<string>` |
| `responseStatusCode` | Svarets statuskode. | `number` |
| `responseTimeInMs` | Svartiden i millisekunder. | `number` |
| `isOnline` | Om monitoren regner svaret som tilkoblet. | `boolean` |

### Monitorer for innkommende forespørsler

| Variabel | Beskrivelse | Type |
| --- | --- | --- |
| `requestBody` | Forespørselens brødtekst. | `string` eller `JSON` |
| `requestHeaders` | Forespørselens hoder unntatt `Cookie`, med navn i små bokstaver. | `Dictionary<string>` |

### Monitorer for SQL-spørringer

| Variabel | Beskrivelse | Type |
| --- | --- | --- |
| `rowCount` | Antallet rader spørringen returnerte. | `number` |
| `scalarValue` | Den første kolonnen i den første raden. | hvilken som helst |
| `firstRow` | Den første raden, som par av kolonne og verdi. | `JSON` |
| `executionTimeInMs` | Hvor lang tid spørringen tok, i millisekunder. | `number` |
| `queryError` | Feilen fra spørringen, hvis det var en. | `string` |
| `isOnline` | Om databasen kunne nås, og spørringen lyktes. | `boolean` |

### Monitorer for databasehelse

`isOnline`, `engineVersion`, `connectionError`, `collectedGroups`, `unavailableGroups` og `metrics`. Se [Variabler for JavaScript-uttrykk](/docs/monitor/database-health-monitor#variabler-for-javascript-uttrykk) på siden om databasehelse-monitor.

### Monitorer for innkommende e-post

`emailSubject`, `emailFrom`, `emailTo`, `emailBody` og `emailHeaders` inneholder e-posten. De fleste sjekker trenger ikke noe uttrykk: bruk e-postfiltertypene — se [Innkommende e-post-monitor](/docs/monitor/incoming-email-monitor#tilgjengelige-filtertyper).

## Eksempler

Hver linje nedenfor er ett komplett uttrykk. For en JSON-brødtekst i et svar som denne:

```json
{
  "item": "hello",
  "count": 3,
  "items": [{ "name": "hello" }]
}
```

| Uttrykk | Samsvarer når |
| --- | --- |
| `"{{responseBody.item}}" === "hello"` | Feltet `item` er `hello`. |
| `{{responseBody.count}} > 2` | Feltet `count` er større enn 2. |
| `"{{responseBody.items[0].name}}" === "hello"` | Det første elementet i `items` har navnet `hello`. |
| `{{responseStatusCode}} === 200 && {{responseTimeInMs}} < 500` | Statusen er 200, og svaret tok mindre enn et halvt sekund. |
| `/hel+o/.test("{{responseBody.item}}")` | Feltet `item` samsvarer med et regulært uttrykk. |
| `"{{responseHeaders.content-type}}".startsWith("application/json")` | Svaret er JSON. Navn på hoder er med små bokstaver. |

Kombiner betingelser med `&&` og `||`, og grupper dem med parenteser:

```javascript
({{responseStatusCode}} === 200 || {{responseStatusCode}} === 204) && {{responseTimeInMs}} < 1000
```

For en monitor for innkommende forespørsler som mottar `{"status": "degraded", "region": "eu"}` som `Content-Type: application/json`:

```javascript
"{{requestBody.status}}" === "degraded" && "{{requestBody.region}}" === "eu"
```

For en monitor for SQL-spørringer der spørringen returnerer et antall, varsle ved et høyt antall eller en treg spørring:

```javascript
{{scalarValue}} > 50 || {{executionTimeInMs}} > 2000
```

For en monitor for databasehelse leser du én måling ved å skrive serienavnet med punktum inne i klammeparentesene eller ved å slå opp i hele objektet `metrics` — begge deler fungerer:

```javascript
{{metrics}}['oneuptime.monitor.database.connections.used.percent'] > 90
```

## Regler for anførselstegn

`{{var}}` erstattes med verdien. For å sammenligne en streng setter du den i anførselstegn, som i `"{{responseBody.item}}" === "hello"`; for å sammenligne et tall lar du det stå uten, som i `{{responseStatusCode}} === 200`.

| Verditype | Skriv den | Eksempel |
| --- | --- | --- |
| Streng | I anførselstegn | `"{{responseBody.status}}" === "ok"` |
| Tall | Uten anførselstegn | `{{responseTimeInMs}} < 500` |
| Boolsk verdi | Uten anførselstegn | `{{isOnline}} === true` |
| Objekt eller matrise | Uten anførselstegn, og slå så opp i det | `{{responseHeaders}}['content-type']` |

Tre ting å passe på:

- **En plassholder i anførselstegn er alene alltid sann.** `"{{responseBody.healthy}}"` er den ikke-tomme strengen `"false"` når feltet er `false`. Sammenlign den: `"{{responseBody.healthy}}" === "true"`, eller la den stå uten anførselstegn: `{{responseBody.healthy}} === true`.
- **Verdier escapes.** Et dobbelt anførselstegn eller et linjeskift i en verdi avslutter ikke strengen for tidlig, så `"{{responseBody}}".includes("Sign in")` finner tekst på en hel HTML-side. Uten et uttrykk gjør filteret **Svartekst** det samme.
- **En sti som mangler, blir stående som den er skrevet.** Hvis sjekken ikke har et slikt felt, blir `{{responseBody.item}}` stående i uttrykket som det er, noe som som regel er en syntaksfeil — så filteret samsvarer ikke.

## Begrensninger

Et uttrykk som kaster en feil, samsvarer ikke, og feilen skrives til OneUptime-serverens logg.

Et uttrykk har 5 sekunder på seg til å kjøre og 128 MB minne, og med verdiene satt inn kan det være 16 MB tekst. Et uttrykk som trenger mer, gir ikke noe svar, så kriteriet vurderes ikke ved den sjekken, med mindre de andre filtrene avgjør det: Det åpner ingenting, det som det har åpnet, forblir åpent, og en status det har satt, blir stående. Monitorens **Overvåkingslogger** forteller hvorfor. Varer det i en time, får monitorens eiere beskjed én gang.

## Feilsøking

:::details Uttrykket samsvarer aldri
Sjekk stien først: en plassholder for en sti som ikke finnes i resultatet av sjekken, fylles ikke inn, noe som vanligvis er en syntaksfeil, og en feil samsvarer aldri. Sjekk deretter anførselstegnene: i anførselstegn er et tall en streng, så `"{{responseStatusCode}}" === 200` samsvarer aldri.
:::

:::details Uttrykket samsvarer alltid
En plassholder i anførselstegn er alene en ikke-tom streng, og den er alltid truthy. Sammenlign den med en verdi.
:::

## Neste steg

:::cards
- [Hendelse- og varslingsmaler](/docs/monitor/incident-alert-templating): Bruk de samme plassholderne i titler og beskrivelser av hendelser.
- [API-monitor](/docs/monitor/api-monitor): Sjekk et HTTP-endepunkt og svaret fra det.
- [Innkommende forespørsel-monitor](/docs/monitor/incoming-request-monitor): Vurder forespørsler som andre systemer sender deg.
:::
