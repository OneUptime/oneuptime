# Opsgenie

Send OneUptime-hændelser til [Opsgenie](https://www.atlassian.com/software/opsgenie). Én arbejdsgang opretter en Opsgenie-advarsel, når en OneUptime-hændelse erklæres, og en anden lukker den, når OneUptime-hændelsen er løst. Brug det, så længe Opsgenie stadig kalder dit team op, og OneUptime overvåger dine systemer.

:::cards
- [Gem API-nøglen](#gem-api-nøglen): Hold Opsgenies nøgle ude af dine arbejdsgange.
- [Opret Opsgenie-advarsler](#opret-en-opsgenie-advarsel-for-hver-hændelse): én arbejdsgang, to blokke.
- [Luk dem](#luk-opsgenie-advarslen): En anden arbejdsgang, der følger hændelsens tilstand.
- [Fejlfinding](#fejlfinding): Når Opsgenie afviser en anmodning.
:::

> [!IMPORTANT]
> Atlassian stoppede salget af Opsgenie i juni 2025 og afslutter supporten i april 2027. OneUptime kalder også folk op, med vagtpolitikker, vagtplaner og eskaleringsregler. Se [Skift fra Opsgenie](/docs/moving-to-oneuptime/opsgenie) for at flytte dit team over: en import henter dine brugere, teams, vagtplaner og eskaleringer over.

## Sådan fungerer det

```mermaid title="To arbejdsgange, én Opsgenie-alarm"
flowchart TB
    declared["Hændelse erklæret"] --> create["Arbejdsgang 1:<br/>Ved oprettelse:<br/>Hændelse"]
    create -->|"POST /v2/alerts"| og["Opsgenie-alarm"]
    resolved["Hændelse løst"] --> update["Arbejdsgang 2:<br/>Ved opdatering:<br/>Hændelse"]
    update -->|"luk via alias"| og
```

Begge arbejdsgange kalder [Opsgenie Alert API](https://docs.opsgenie.com/docs/alert-api). Den første giver advarslen et `alias` dannet ud fra OneUptime-hændelsens ID, og den anden lukker advarslen via det alias.

## Før du går i gang

- En Opsgenie-integration af typen **API** og dens **API Key**. Tilføj en under **Settings → Integrations** i Opsgenie, eller under et teams **Integrations** for at sende advarsler til det team.
- Din Opsgenie-region. Konti i Europa, som logger ind på `app.eu.opsgenie.com`, bruger `api.eu.opsgenie.com`. Alle andre bruger `api.opsgenie.com`.
- I OneUptime rettigheden til at oprette arbejdsgange og globale variabler. På OneUptime Cloud kræver arbejdsgange **Growth**-abonnementet eller højere.

## Gem API-nøglen

:::steps
1. Gå til **Arbejdsgange → Globale variabler**, og klik på **Opret Arbejdsgangsvariabel**.
2. Giv den navnet `OPSGENIE_KEY`, og klik på **Næste**.
3. Indsæt API-nøglen i **Indhold**, slå **Hemmelighed** til, og klik på **Opret Arbejdsgangsvariabel**.
:::

En hemmelig variabel erstattes med `[REDACTED]` i kørselslogs, så nøglen vises aldrig i en kørsel.

## Opret en Opsgenie-advarsel for hver hændelse

:::steps
### Opret arbejdsgangen

Gå til **Arbejdsgange**, klik på **Opret arbejdsgang** og derefter på **Start fra bunden**. Giv den navnet `Incidents to Opsgenie`, og klik på **Opret arbejdsgang**.

### Tilføj triggeren

Klik på den stiplede blok **Vælg, hvad der starter denne arbejdsgang**, og vælg **Ved oprettelse: Hændelse**. Klik på triggeren: dens **Felter, der sendes videre** starter med **Titel**, så klik på **Tilføj felt**, og vælg **Beskrivelse**.

### Opret advarslen

Klik på **Tilføj komponent**, tilføj en **API-kald POST (JSON)**-blok, og forbind triggerens **Succes**-punkt med den. Sæt dens **URL** til `https://api.opsgenie.com/v2/alerts`, eller `https://api.eu.opsgenie.com/v2/alerts` i Europa. Sæt under **Flere felter** dens **Anmodningsheadere** til:

```json
{ "Authorization": "GenieKey {{global.variables.OPSGENIE_KEY}}" }
```

Og dens **Anmodningsbrødtekst** til:

```json
{
  "message": "{{local.components.incident-on-create-1.returnValues.model.title}}",
  "alias": "oneuptime-{{local.components.incident-on-create-1.returnValues.model._id}}",
  "description": "{{local.components.incident-on-create-1.returnValues.model.description}}",
  "priority": "P1",
  "source": "OneUptime"
}
```

### Test det, og slå det derefter til

Klik på **Kør arbejdsgang**, vælg en testhændelse under **Hændelse**, og kør den. Trinnet **API-kald POST (JSON)** viser et `202`-svar, og advarslen dukker op i Opsgenie et øjeblik senere. Slå derefter **Aktiveret** til øverst i **Bygger**.
:::

Opsgenies skema er ordet `GenieKey`, et mellemrum og derefter nøglen. Opsgenie begrænser `message` til 130 tegn, og prioriteterne går fra `P1` til `P5`: se [Tilknyt prioriteter](#tilknyt-prioriteter) for at sende hver hændelses egen.

## Luk Opsgenie-advarslen

En arbejdsgang har én trigger, så det kræver en anden arbejdsgang at lukke den, startet når en hændelses tilstand ændres.

:::steps
### Tilføj triggeren "Ved opdatering: Hændelse"

Opret en arbejdsgang med navnet `Close Opsgenie alerts`, og vælg **Ved opdatering: Hændelse** som trigger. Klik på **Tilføj felt** i **Felter, der holdes øje med**, og vælg **Current Incident State**, så den kun kører, når tilstanden ændres. Spørg i **Felter, der sendes videre**, om den nye tilstand er en løst tilstand: klik på **Tilføj felt**, åbn **Current Incident State**, og vælg **Is Resolved State**. Eller klik på **Rediger som JSON**, og erstat JSON'en med:

```json
{ "_id": true, "currentIncidentState": { "isResolvedState": true } }
```

### Kontrollér, at hændelsen er løst

Tilføj en **Hvis / Ellers**-blok efter triggeren. Sæt **Værdi, der skal tjekkes** til `{{local.components.incident-on-update-1.returnValues.model.currentIncidentState.isResolvedState}}` og **Sammenligning** til **er sand**.

### Luk advarslen

Tilføj en **API-kald POST (JSON)**-blok efter **Ja**-siden, med de samme **Anmodningsheadere** og denne **URL**:

```text
https://api.opsgenie.com/v2/alerts/oneuptime-{{local.components.incident-on-update-1.returnValues.model._id}}/close?identifierType=alias
```

Sæt dens **Anmodningsbrødtekst** til `{ "source": "OneUptime", "note": "Resolved in OneUptime" }`.

### Slå det til

Slå **Aktiveret** til, og løs derefter en testhændelse i OneUptime. Opsgenie lukker sin advarsel.
:::

`identifierType=alias` fortæller Opsgenie, at adressen angiver advarslen ved dens alias og ikke ved dens eget ID.

## Tilknyt prioriteter

For at sende hver hændelses alvorlighed som en Opsgenie-prioritet tilføjer du en **Kør egen JavaScript**-blok mellem triggeren og **API-kald POST (JSON)**-blokken.

1. Klik på **Tilføj felt** i triggerens **Felter, der sendes videre**, åbn **Hændelsesalvor**, og vælg **Navn**.
2. Sæt blokkens **Argumenter** til `{ "severity": "{{local.components.incident-on-create-1.returnValues.model.incidentSeverity.name}}" }` og dens **JavaScript-kode** til:

   ```javascript
   // Your incident severities, by name, to Opsgenie's priorities.
   const PRIORITY = {
     "Critical Incident": "P1",
     "Major Incident": "P2",
     "Minor Incident": "P3",
   };

   return { priority: PRIORITY[args.severity] || "P3" };
   ```

3. Sæt `"priority"` i anmodningens brødtekst til `"{{local.components.javascript-1.returnValues.returnValue.priority}}"`.

Navnene ovenfor er de tre alvorligheder, et nyt projekt starter med. Brug dine egne, hvis du har omdøbt dem.

## Fejlfinding

:::details Opsgenie svarer 401 eller 403
Nøglen er forkert, eller den hører til den anden region. Kontrollér, at headeren indeholder `GenieKey`, et mellemrum og nøglen, at nøglen tilhører en **API**-integration, og at værten passer til din region: `api.opsgenie.com` eller `api.eu.opsgenie.com`.
:::

:::details Lukningen svarer 404
Ingen advarsel har det alias. Begge arbejdsgange skal danne aliasset på samme måde, `oneuptime-` efterfulgt af hændelsens `_id`, og URL'en skal ende på `?identifierType=alias`.
:::

:::details Advarslen dukker aldrig op, selvom trinnet viser 202
Opsgenie svarer `202`, før den behandler anmodningen, så en anmodning, den senere afviser, viser stadig `202`. Find anmodningen i Opsgenies logs for at se, hvorfor den blev afvist, f.eks. en integration, der er slået fra.
:::

:::details Arbejdsgangen kører aldrig
Kontrollér, at den er slået til: **Aktiveret**, øverst i dens **Bygger**. Åbn derefter **Kørsler**: en kørsel, der tog **Nej**-siden af **Hvis / Ellers**-blokken, er en opdatering, der ikke var en løsning.
:::

## Næste trin

:::cards
- [Skift fra Opsgenie](/docs/moving-to-oneuptime/opsgenie): Hent dit team, dine vagtplaner og eskaleringer over, før Opsgenie lukker.
- [Eskaleringsregler](/docs/on-call/escalation-rules): Kald folk op fra OneUptime selv.
- [PagerDuty](/docs/integrations/pagerduty): De samme to arbejdsgange til PagerDuty.
- [Oversigt over integrationer](/docs/integrations/index): Mønstrene bag hver integration.
:::
