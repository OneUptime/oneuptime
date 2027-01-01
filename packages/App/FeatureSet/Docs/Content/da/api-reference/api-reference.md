# OneUptime API-reference

Alt, hvad du kan gøre i OneUptime-dashboardet, kan du også gøre via dets REST API: automatisere gentaget arbejde, forbinde OneUptime med dine andre værktøjer eller bygge dine egne integrationer. Denne side viser, hvordan du laver din første forespørgsel, og de regler, hver forespørgsel følger. Hvert endpoint og hvert felt står i den [fulde API-reference](/reference).

:::cards
- [Lav din første forespørgsel](#lav-din-første-forespørgsel): En API-nøgle, én header og en curl-kommando.
- [Forespørgsler og svar](#forespørgsler-og-svar): De seks forespørgsler, hver ressource har, og hvad hver statuskode betyder.
- [Abonnementer og API'et](#abonnementer-og-apiet): Hvad et abonnement sælger, og hvad der stadig virker under det.
- [Navngiv og skriv poster](#navngiv-og-skriv-poster): ID'er, referencer, kontakter og de felter, OneUptime udfylder.
- [Tilstande og episoder](#tilstande-og-episoder): Den tilstand, en post starter i og bevæger sig igennem.
- [Hvad en forespørgsel kan nå](#hvad-en-forespørgsel-kan-nå): Læsninger, ændringer og sletninger, ét projekt ad gangen.
:::

## Sådan besvares en forespørgsel

API'et er bygget op efter REST: standard-HTTP-metoder og -statuskoder, JSON ind og JSON ud. Hver forespørgsel bærer en API-nøgle og passerer nogle få kontroller. Den første kontrol, den fejler, svarer med en statuskode og `{ "message": "..." }`, så beskeden siger, hvad der stoppede den.

```mermaid title="De kontroller, en forespørgsel passerer"
flowchart TB
    R["En forespørgsel med<br/>en ApiKey-header"] --> K["Er API-nøglen gyldig?<br/>Hvis ikke: 400"]
    K --> P["Har projektet<br/>abonnementet?<br/>Hvis ikke: 402"]
    P --> A["Må nøglen gøre det?<br/>Hvis ikke: 404 eller 422"]
    A --> V["Er hver nævnt post din?<br/>Hvis ikke: 400"]
    V --> OK["Svaret, med 200"]
```

## Lav din første forespørgsel

Alle API-forespørgsler godkendes med en API-nøgle. En nøgle hører til ét projekt og gør det, dens tilladelser tillader.

:::steps
### Opret en API-nøgle

Åbn **Projektindstillinger → Avanceret → API-nøgler**, og klik på **Opret API-nøgle**. Giv den et **Navn**, og vælg under **Adgang**, hvad den må: **Projektadministrator**, **Projektmedlem**, **Seer** eller **Vælg tilladelser senere** for at tilføje enkelte tilladelser på nøglens side. Nøglen udløber om et år, medmindre du vælger en anden dato under **Avanceret**.

### Kopiér nøglen

OneUptime viser nøglen én gang, i dialogen **Kopiér din API-nøgle**: kopiér den, før du trykker på **Færdig**, for ingen side viser den igen. Hold den ude af din kode:

```bash
export ONEUPTIME_API_KEY="your-api-key"
```

### Send en forespørgsel

Vis de første ti monitorer. Nøglen læser sit eget projekt, så forespørgslen nævner intet projekt:

```bash
curl -X POST 'https://oneuptime.com/api/monitor/get-list?skip=0&limit=10' \
  -H "ApiKey: $ONEUPTIME_API_KEY" \
  -H 'Content-Type: application/json' \
  -d '{ "select": { "name": true } }'
```

Svaret er `{ "data": [...], "count": ... }`: monitorerne, og hvor mange der er i alt. På en selvhostet installation bruger du din egen OneUptime-adresse i stedet for `https://oneuptime.com`.
:::

### Eksempler for hver ressource

Hver ressource i OneUptime-dashboardet har en sektion **Udvikler** i sin sidemenu, foldet sammen indtil du åbner den. Dens side **API** har kørselsklare `curl`-kommandoer for den ressource, rettet mod dit OneUptime og udfyldt fra dit eget projekt: læs, ændr og slet den fra ressourcens egen side, eller vis, tæl og opret fra en listeside (for eksempel **Monitorer**). Kommandoerne læser din API-nøgle fra miljøvariablen `ONEUPTIME_API_KEY`.

Eksemplerne er skrevet til ressourcen. På listen **Hændelser** viser listeforespørgslen for eksempel sit svar med din første hændelse, filtrene finder hændelser, der ikke er løst, af én alvorlighed, om én monitor eller fra de sidste syv dage, med dine egne tilstande, alvorligheder og monitorer, og oprettelsesforespørgslen erklærer en hændelse med en af dine alvorligheder, med en linje om, hvad hvert felt er til. En hændelses egen side læser den med dens rigtige svar, flytter den til en anden af dine alvorligheder og har dens almindelige opgaver: kvittér for den og løs den (med dit projekts egne tilstande), og tilføj interne eller offentlige noter. Hver API-side slutter med ressourcens endpoints.

## Forespørgsler og svar

Hver ressource har de samme forespørgsler, under `https://oneuptime.com/api` og ressourcens sti, som `/monitor` eller `/incident`:

| Forespørgsel | Metode og sti | Hvad bodyen indeholder |
| --- | --- | --- |
| Vis liste | `POST /api/<resource>/get-list` | `query`, `select` og `sort` |
| Tæl | `POST /api/<resource>/count` | `query` |
| Læs én | `POST /api/<resource>/<id>/get-item` | `select` |
| Opret | `POST /api/<resource>` | `{ "data": { ... } }` |
| Ændr én | `PUT /api/<resource>/<id>` | `{ "data": { ... } }`, de felter, der skal ændres |
| Slet én | `DELETE /api/<resource>/<id>` | Intet |

`POST /api/<resource>/<id>/update-item` og `POST /api/<resource>/<id>/delete-item` ændrer og sletter også én post, for klienter, der kun sender `POST`.

### Filtrér, sortér og bladr

En liste eller en optælling tager en `query`. Et felt med en værdi matcher den værdi; et objekt med en `_type` sammenligner:

| `_type` | Matcher |
| --- | --- |
| `Search` | Tekst, der indeholder `value` |
| `NotEqual` | Alt undtagen `value` |
| `GreaterThan`, `LessThan` | Senere datoer eller større tal, eller tidligere og mindre |
| `InBetween` | Datoer eller tal mellem `startValue` og `endValue` |
| `Includes` | En hvilken som helst af værdierne i `value` |
| `IsNull`, `NotNull` | Ingen værdi, eller en hvilken som helst værdi |

Et felt i en post, som ressourcen nævner, filtreres under dens relation: `"user": { "name": { "_type": "Search", "value": "ada" } }` finder de teammedlemmer, hvis brugers navn indeholder »ada«. At filtrere på et felt kræver tilladelse til at læse det, gennem en relation som på selve ressourcen: et filter på et felt, du ikke må læse, afvises med en `422`, der nævner feltet. Gennem en relation afvises et felt, som kun personen selv må læse, for eksempel en brugers tidszone eller vedkommendes notifikationsmetoder og vagtlogs, for alle, både i et filter og i en sortering, fordi relationen kan nævne enhver persons post.

En ressource med ejere - en monitor, en hændelse, en vagtpolitik og enhver anden med bruger- og teamejere - filtreres også efter, hvem der ejer den, under `owners`: `"owners": { "_type": "OwnedBy", "userIds": ["..."], "teamIds": ["..."] }` finder de poster, som en eller flere af de personer og teams ejer. `match` er `AnyOf`, medmindre du sætter den: `NoneOf` finder de poster, som ingen af dem ejer, også poster uden ejere, og `AnyOwner` og `NoOwner` finder de poster, der har en ejer eller ingen, uden at nævne nogen. Et teams medlemmer er ikke ejere af det, teamet ejer. Ét filter nævner højst 1.000 personer og teams i alt, en ressource uden ejere afviser det med en `400`, og at filtrere efter ejere uden tilladelse til at læse dem afvises med en `422`.

Et filter kan også nævne den person, der sender det, og vedkommendes teams, i stedet for ID'er: `"me": true` står for dig, og `"myTeams": true` for de teams, du er medlem af i projektet, så `"owners": { "_type": "OwnedBy", "me": true, "myTeams": true }` finder de poster, som du eller et af dine teams ejer. De læses, hver gang forespørgslen sendes, så en gemt forespørgsel, som en anden sender igen, finder vedkommendes poster, og `myTeams` følger dig, når du kommer med i og forlader teams. De bruges sammen med `userIds`, `teamIds` og `NoneOf` ligesom ID'er. En API-nøgle er ingen person og har ingen teams: et filter med en af dem, sendt med en API-nøgle, afvises med en `400`.

`select` nævner de felter, der skal returneres, og `_id` kommer altid med. `sort` ordner dem, `ASC` eller `DESC`; uden sortering kommer de nyeste først. En liste returnerer 10 poster, medmindre du sætter `limit`, op til 10.000, og `skip` springer først så mange over: bliv ved med at hæve `skip` med `limit`, indtil du har `count` af dem. På en lang liste tager det tid at tælle hvert match: tilføj `countUpTo`, for eksempel `10000`, så stopper optællingen der, eller ved sidens slutning, hvis den ligger længere fremme. Når flere poster matcher, er `count` der, hvor optællingen stoppede, og svaret har også `"isCountCapped": true`: med `"countUpTo": 1` fortæller det, om der kommer flere poster efter siden. Tilføj `?output-type=csv` til en listeforespørgsel for at få CSV i stedet for JSON. Et `select`, der nævner et felt, dine tilladelser ikke lader dig læse, afvises med en `422`, der nævner feltet; tilføj `"readableColumnsOnly": true` til en liste- eller `get-item`-forespørgsel, så udelades de felter i stedet fra svaret.

Et felts rækkefølge kan også sige, hvor posterne uden en værdi i det kommer hen: `{ "declaredAt": { "direction": "DESC", "nulls": "LAST" } }` sætter de seneste først og dem uden værdi sidst, og `FIRST` sætter dem først. En relation til én post sorterer efter et felt i den post, den nævner: `{ "incidentSeverity": { "order": "ASC" } }` viser hændelser i rækkefølgen af deres alvorligheder. En relation, der kun får en retning, som i `{ "incidentSeverity": "DESC" }`, afvises med en `400`, der i stedet nævner et felt at sortere efter, og det samme gør en relation til mange poster, såsom en hændelses `labels`: hver hændelse har en liste af dem, og en liste har ikke én værdi at sætte hændelser i rækkefølge efter. At sortere efter et felt kræver også tilladelse til at læse det, gennem en relation som på selve ressourcen: en sortering efter et felt, du ikke må læse, afvises med en `422`.

For eksempel de monitorer, hvis navn indeholder »checkout«, oprettet siden starten af 2026, de nyeste først:

```bash
curl -X POST 'https://oneuptime.com/api/monitor/get-list' \
  -H "ApiKey: $ONEUPTIME_API_KEY" \
  -H 'Content-Type: application/json' \
  -d '{
    "query": {
      "name": { "_type": "Search", "value": "checkout" },
      "createdAt": { "_type": "GreaterThan", "value": "2026-01-01T00:00:00.000Z" }
    },
    "select": { "name": true, "createdAt": true },
    "sort": { "createdAt": "DESC" },
    "limit": 100
  }'
```

Datoer og id'er ud over `_id` kommer pakket ind, som `{ "_type": "DateTime", "value": "..." }` og `{ "_type": "ObjectID", "value": "..." }`: læs dem fra `value`.

Hvert id, en anmodning filtrerer efter eller skriver - `_id`, et felt som `monitorId` og hver post, en relation oplister, som `"labels": [{ "_id": "..." }]` - er et UUID, sendt som tekst eller pakket ind, sådan som det kommer tilbage. Alt andet, som tekst, der ikke er et UUID, eller et objekt i stedet for et id, afvises med en `400`, der navngiver feltet og siger, om det stod i `query` eller i `data`, og intet bliver læst eller skrevet:

```text
Invalid ID for "currentIncidentStateId" in the query: "resolved". An ID is a UUID, such as "550e8400-e29b-41d4-a716-446655440000".
```

### Optælling efter gruppe

`POST /api/<resource>/count-by-group` fortæller i én anmodning, hvor mange af de poster, en `query` matcher, der har hver værdi af ét til tre felter: monitorerne med hver status, for eksempel, og hvor mange af dem der er sat på pause. Angiv felterne i `groupBy`, hvert én gang:

```bash
curl -X POST 'https://oneuptime.com/api/monitor/count-by-group' \
  -H "ApiKey: $ONEUPTIME_API_KEY" \
  -H 'Content-Type: application/json' \
  -d '{ "query": {}, "groupBy": ["currentMonitorStatusId", "disableActiveMonitoring"] }'
```

Svaret er `{ "groups": [{ "values": { ... }, "count": 12 }], "hasMore": false }`: hver gruppes værdi af hvert felt, og hvor mange poster der har dem. En værdi er JSON: et ID som tekst, en dato som ISO-tekst, `null` for ingen. De største grupper kommer først, højst 1.000 af dem, og `hasMore` er `true`, når der var flere.

Et felt med få værdier kan grupperes: ID'et på en anden post, en kontakt, kort tekst som en status eller en type, eller et tal. Postens eget `_id`, et felt, der er unikt for hver post, en hemmelighed og en dato kan ikke, og en `groupBy`, der nævner et af dem, afvises med en `400`, ligesom en, der nævner intet felt, mere end tre eller et felt to gange. Et felt, du ikke må læse, afvises med en `422`, som en liste, der vælger det, ville blive. Ligesom `/count` tæller den kun de poster, du må læse: en privat hændelse kun for dem, der må se den. Nogle ressourcer afviser en optælling efter gruppe med en `400`, blandt dem advarsler: deres læsninger holder poster skjult for nogle læsere på måder, en optælling efter gruppe ikke kan følge. Tæl dem med `/count`, én værdi ad gangen. Den [fulde API-reference](/reference) viser de felter, hver ressource kan grupperes efter.

### Statuskoder

| Kode | Hvad den betyder | Læs mere |
| --- | --- | --- |
| `200` | Den gik igennem. En liste eller en optælling svarer med de poster, du må læse, ingen når der ikke er nogen. | [Læs én post ud fra dens ID](#læs-én-post-ud-fra-dens-id) |
| `400` | Forespørgslen er forkert: API-nøglen er ugyldig, en værdi er ikke tilladt, et felt kan ikke skrives, en nævnt post er ikke din, eller den ændrer flere projekter på én gang. Beskeden siger, hvad der er galt. | [Poster, som en forespørgsel nævner](#poster-som-en-forespørgsel-nævner) |
| `402` | Projektets abonnement indeholder ikke det, forespørgslen bruger. Beskeden nævner abonnementet. | [Funktioner, dit abonnement ikke indeholder](#funktioner-dit-abonnement-ikke-indeholder) |
| `404` | Posten findes ikke, ligger i et andet projekt eller er en, du ikke må læse: samme svar i hvert tilfælde. | [Ændre eller slette en post, du ikke må læse](#ændre-eller-slette-en-post-du-ikke-må-læse) |
| `413` | Brødteksten er større, end OneUptime tager imod i forespørgslen: 1 MB med højst 100.000 JSON-værdier i de fleste forespørgsler, og 50 MB i en, der sender en fil, et dashboard eller en statusside. Beskeden siger grænsen. På en server, du selv driver, hæver `REQUEST_BODY_MAX_BYTES` og `REQUEST_BODY_MAX_JSON_VALUES` grænsen for de fleste forespørgsler. | [Forespørgsler og svar](#forespørgsler-og-svar) |
| `422` | Du må ikke gøre dette: API-nøglen har ingen tilladelse til denne slags post, du må læse posten, men ikke ændre den, eller en tilladelses etiketter udelukker den. Beskeden siger hvorfor. | [Ændre eller slette en post, du ikke må læse](#ændre-eller-slette-en-post-du-ikke-må-læse) |
| `500` | Noget fejlede på serveren. Når ejeren af en ny post ikke kan skrives, fjernes posten igen, så oprettelsen kan prøves igen. | [Poster, som en forespørgsel nævner](#poster-som-en-forespørgsel-nævner) |

## Abonnementer og API'et

### Funktioner, dit abonnement ikke indeholder

I OneUptime Cloud sælges nogle ressourcer i et abonnement: single sign-on-udbydere og SCIM-forbindelser i **Scale**; API-nøgler, vagtplaner samt notifikationsregler og opsummeringer til Slack og Microsoft Teams i **Growth**, blandt andre. At oprette en, ændre den eller slå den til kræver det abonnement. Under det afvises forespørgslen med `402 Payment Required`, og beskeden nævner abonnementet.

Nogle indstillinger for en ressource sælges i et abonnement på samme måde. For eksempel: en statusside, der er privat, der skjuler en af sine lister, eller som har brugerdefineret HTML, CSS eller JavaScript, e-mailrapporter, abonnenter via SMS, Slack, Microsoft Teams eller webhook, eller en IP-tilladelsesliste; et dashboard, der deles offentligt, eller dets IP-tilladelsesliste; en formulars IP-tilladelsesliste; et projekts auditlogs. Vejledningen til hver af dem og dashboardet ved siden af indstillingen nævner det abonnement, den kræver. En sådan indstilling kræver sit abonnement, hver gang den skrives - når ressourcen oprettes med den, ligesom når den ændres senere -, så en oprettelse, der slår en af dem til under abonnementet, også afvises med `402`. En indstilling, der står på sin standardværdi eller sættes tilbage til den, virker på alle abonnementer: en oprettelse, der lader disse indstillinger være, går igennem, og det samme gør en Terraform-konfiguration, der ikke sætter dem.

Det, et projekt allerede har, kan stadig administreres uanset abonnement, for eksempel når en prøveperiode slutter, eller abonnementet går ned:

- du kan slette de poster;
- du kan slå en fra, på en ressource med et felt `isEnabled`, ved at sende `"isEnabled": false` og intet andet;
- du kan vise og læse dem, et projekt skal finde, efter at abonnementet er gået ned - for at slå dem fra eller for at se, hvad der er stoppet: single sign-on-udbydere, SCIM-forbindelser, API-nøgler og deres tilladelser, vagtplaner samt notifikationsregler og opsummeringer til Slack og Microsoft Teams.

De sædvanlige tilladelser afgør stadig, hvem der må hvad, præcis som på abonnementet. At læse de andre ressourcer, et abonnement sælger, som skabeloner, brugerdefinerede felter, monitorgrupper, vagtlogs og formularindsendelser, kræver stadig abonnementet: at læse dem er at bruge funktionen. En API-nøgles tilladelser slettes ikke én ad gangen under **Growth**, fordi sletning af en blokeringstilladelse ville give nøglen mere adgang; slet i stedet nøglen.

### API-nøgler og SCIM under deres abonnement

I OneUptime Cloud virker et projekts API-nøgler kun, mens projektet er på **Growth** eller derover, og dets SCIM-forbindelser - projektets egne og dets statussiders - virker kun fuldt ud, mens det er på **Scale** eller derover. Når projektet kommer under det abonnement:

- Hver forespørgsel, der laves med en af projektets API-nøgler, afvises med `402 Payment Required`, uanset hvad den beder om: REST API'et og alt, der kalder det med en API-nøgle - Terraform, `oneuptime`-CLI'en, MCP-klienter, der er forbundet med en API-nøgle, arbejdsgange, der sender en i en forespørgselsheader, og dine egne scripts. Beskeden nævner abonnementet: `API keys need the Growth plan. This project's plan does not include them, so its API keys stopped working. The keys are kept: upgrade the project to Growth in Project Settings > Billing and Invoices > Billing and they work again.`
- Dets SCIM-forbindelser fjerner kun personer. At deaktivere og slette personer og fjerne dem fra grupper virker stadig, så alle, der rejser, stadig mister deres adgang; hver SCIM-forespørgsel, der ville tilføje eller ændre personer eller grupper, afvises med `402` i SCIM-fejlformatet, så din identitetsudbyder viser hvorfor ([SCIM under abonnementet Scale](/docs/identity/scim#under-planen-scale)).

Intet slettes eller slås fra. Nøglerne og forbindelserne bevares, og de virker fuldt ud igen, som de er, så snart projektet er tilbage på abonnementet: ingen nye nøgler at lave, intet at sætte op igen i din identitetsudbyder. En abonnementsændring træder i kraft inden for et minut.

Under **Growth** viser **Projektindstillinger** > **Avanceret** > **API-nøgler** de nøgler, projektet stadig har, og siger, at de er stoppet, så enhver af dem kan slettes (tilbagekaldes) på alle abonnementer. At oprette eller ændre nøgler kræver **Growth**. **Projektindstillinger** > **Fakturering og fakturaer** > **Fakturering** angiver, hvor mange API-nøgler et lavere abonnement stopper, og hvor mange SCIM-forbindelser det begrænser, på hvert abonnement, du kan vælge, og hvad projektets abonnement har stoppet; Projektejere får en e-mail, når en abonnementsændring stopper dem. Ejerne af projekter, der allerede lå under disse abonnementer, da dette begyndte, får én e-mail, der siger, hvad der er stoppet, og hvordan det slås til igen.

Kun et projekts API-nøgler og SCIM-forbindelser berøres. Personer berøres ikke: at logge ind på dashboardet og MCP-klienter, der er forbundet ved at logge ind, virker som før. Indtagelsesnøgler til telemetri, sondenøgler og agentnøgler er ikke API-nøgler og bliver ved med at virke. Selvhostede installationer har ingen abonnementer, så for dem ændres intet.

## Navngiv og skriv poster

### Find en ressources ID

Forespørgsler, der læser, ændrer eller sletter én ressource, nævner den ved dens ID, et UUID. På ressourcens egen side slutter dens detaljekort med en lille linje **ID**, der viser begyndelsen af ID'et: klik på ID'et, eller på kopiknappen ved siden af, for at kopiere hele ID'et. Lister, der tilbyder det, har **Vis ID** i en rækkes menu **⋯**, og ID'et er også den sidste del af sidens adresse. Dit projekts ID er det første på kortet **Projektdetaljer** under **Projektindstillinger → Projekt**.

### Poster, som en forespørgsel nævner

Mange ressourcer nævner andre poster: en monitor sine etiketter og sonder, en abonnent på en statusside sin statusside, en netværksenhed sit site, et medlem af en hændelse hændelsen og rollen. Hver regel nedenfor gælder ens for API'et, Terraform og arbejdsgange:

| Når en forespørgsel | skal den | Ellers |
| --- | --- | --- |
| nævner en post ved dens ID | nævne en post i dit projekt | `400` |
| opretter en post, der læses via en anden, som en note | oprette den under en, du må læse | `400`, eller `422` uden tilladelse til at læse den slags post |
| flytter en post ind under en anden | flytte den ind under en, du må læse | `400` |
| viser poster, eller nævner en i et eget felt | nævne poster, som din læsetilladelse når | `400` |
| nævner en indstilling, der indeholder legitimationsoplysninger | komme fra en, der må læse den slags indstilling | `400` |
| opretter eller giver en post nye etiketter med en tilladelse, der er begrænset til etiketter | give posten en af de etiketter | `422` |
| nævner én post på to måder | nævne den samme post begge gange | `400` |

#### Hvert ID skal høre til dit projekt

Hvert ID, du sender for en post, som en ressource nævner, skal være en post i dit projekt — dashboardets vælgere tilbyder intet andet — og forespørgsler fra Terraform og arbejdsgange holdes til det samme. Et ID for en post i et andet projekt og et ID, der ikke findes, afvises ens, med en `400`, der nævner feltet og ID'et:

```text
This network device references records that are not in this project: Network Site "…". Please pick values from this project and try again.
```

Personer kontrolleres ud fra medlemskab: en, der ikke er medlem af projektet, afvises på samme måde. En global sonde, som alle projekter kan bruge, tæller som dit projekts. En ændring af en ressource kontrollerer kun de ID'er, ændringen tilføjer, så en ressource, der nævner noget, som siden er forsvundet, stadig kan gemmes.

#### Poster, der læses via en anden

En post, der læses via en anden - en hændelses eller en advarsels noter og tilstandstidslinje, en statussides meddelelser, domæner og grupper - skal også nævne en, du må læse, efter den regel, en læsning af den følger: en hændelse uden for de etiketter eller ejere, din tilladelse til at læse hændelser når, med en etiket, som en blokering af læsning af hændelser fjerner, eller markeret som privat, uden at du er blandt dens ejere, direkte eller via et team (Projektejere og Projektadministratorer ser hver privat hændelse, advarsel og episode), afvises med samme `400`, og intet skrives. Hver statusside, en meddelelse nævner, skal være en, du må læse, og en nøgle, hvis tilladelse til at læse statussider kun når nogle af dem, skal nævne mindst én. En tilladelse til at oprette en sådan post kræver en til at læse den post, den oprettes under; uden den afvises oprettelsen med en `422`, der nævner de tilladelser, der ville lade den komme igennem:

```text
You do not have permissions to create Incident Internal Note. It is read through its Incident, and you need one of these permissions to read Incidents: …
```

En ændring, der flytter en sådan post, følger samme regel: hver post, den tilføjer som overordnet - en anden statusside for en meddelelse, en anden tjeneste for en post, der læses via sin tjeneste - skal være en, du må læse, ellers afvises ændringen med samme `400`, og intet skrives. De overordnede poster, en post allerede har, kontrolleres ikke igen, og en ændring, der efterlader den under ingen, kræver en tilladelse til at læse den slags post, der når dem alle, ligesom en oprettelse, der ikke nævner nogen.

#### Ejere

En ressources ejere - bruger- og teamejerposterne for en monitor, en vagtpolitik, et dashboard og enhver anden ressource med ejere - læses på samme måde via den ressource, de ejer: at vise, læse, tilføje og fjerne dem kræver en tilladelse til at læse den ressource, under dens etiketter og ejere, og en ejerpost for en ressource, du ikke må læse, besvares, som om den ikke fandtes. At tilføje og fjerne dem holder sig også til omfanget af den tilladelse, der giver lov til det: en med omfanget `Owned` når kun ejerne af ressourcer, som du eller et af dine teams ejer, og at tilføje en ejer til en hvilken som helst anden ressource afvises med en `422`, der siger det.

#### Poster, en skrivning viser eller nævner

De poster, en oprettelse eller ændring viser - en hændelses monitorer og vagtpolitikker, en advarsels tjenester, en vedligeholdelseshændelses statussider, en regels runbooks - holder sig til din tilladelse til at læse den slags post, når du har en, og under alle omstændigheder til en blokering med etiketter af læsningen: en uden for dem afvises med samme `400`. En ændring kontrollerer kun de poster, den tilføjer til en liste, så dem, listen allerede indeholder, bliver.

Den ene post, en oprettelse eller ændring nævner i et eget felt - en advarsels monitor, den monitor, en statussideressource viser, et omkostningsbudgets tjeneste, den hændelse, en runbook-kørsel er knyttet til - følger samme regel, under begge sine navne: en uden for din tilladelse til at læse den slags post, eller med en etiket, som en blokering af læsningen fjerner, afvises med samme `400`. En ændring kontrollerer den kun, når den nævner en anden post end den, feltet allerede indeholder. OneUptimes globale sonder og AI-agenter, som alle projekter kan bruge, forbliver åbne for alle projekter. De poster, en skabelon udfylder for dig, kontrolleres på samme måde, når de er udfyldt, før noget gemmes: de monitorer, statussider og vagtpolitikker, en hændelsesskabelon tilføjer til en hændelse, der erklæres ud fra den, skal være nogle, du må læse, som om du selv havde valgt dem.

#### Indstillinger, der indeholder legitimationsoplysninger

En indstilling, der indeholder legitimationsoplysninger - en SMTP-server, en udbyder af opkald og SMS, SNMP-legitimationer, en videoopkaldsforbindelse, en API-nøgle, en ekstern MCP-server - nævnes kun af en, der må læse den slags indstilling: en statussides `smtpConfig` og `callSmsConfig`, en politik for indgående opkalds `projectCallSMSConfig`, en netværksenheds eller et sites `snmpCredentialProfile`, en hændelses eller advarsels videoopkaldsforbindelse `videoCallConnection`, en API-nøgletilladelses `apiKey` og `externalMcpServers` i en AI-regel. At nævne en uden tilladelse til at læse den slags indstilling - eller med en, som en blokering uden etiketter fjerner - afvises med samme `400`, under begge dens navne; en ændring, der beholder den indstilling, en post allerede nævner, spørges der ikke om. Nummersøgningen og listen over egne numre i en politik for indgående opkald kræver samme læsning af den opkalds- og SMS-konfiguration, de nævner.

#### Etiketter og ejere ved oprettelse

En oprettelsestilladelse, der er begrænset til etiketter, opretter kun poster, der bærer en af dens etiketter - for en post uden egne etiketter poster under en, der bærer en -, medmindre en anden tilladelse til at oprette den slags post når hele projektet, og en blokering med etiketter på en oprettelsestilladelse afviser en post, der bærer en af dens etiketter. En oprettelse uden for dem afvises med en `422`, der nævner etiketterne:

```text
Your access lets you create Status Pages only with one of these labels: Production. Add one of them and try again.
```

En oprettelsestilladelse med omfanget **Owned** opretter kun en monitor, en statusside eller en anden post med egne ejere for en person, som bliver en af dens ejere, og en note eller en anden post, der tager sine ejere fra den post, den hører til, kun under en, som du eller et af dine teams ejer.

Opretteren gøres til ejer lige efter, at posten er gemt, før der sker noget andet med den. Hvis ejerrækken ikke kan skrives, fjernes posten igen, og oprettelsen afvises med en `500`, så der ikke efterlades nogen post, som dens opretter ikke kunne nå.

#### En ændring af etiketter

En ændring af de etiketter, en post bærer - dens egne etiketter eller, for en post uden egne etiketter, de poster, den nævner - holder sig på samme måde til din tilladelse til at ændre den slags post: med en, der er begrænset til etiketter, beholder posten mindst én af dem, medmindre en anden tilladelse til at ændre den når hele projektet, og en blokering med etiketter på en ændringstilladelse afviser at give den en af dens etiketter. En sådan ændring afvises med en `422`, der nævner etiketterne:

```text
Your access lets you change Monitors only with one of these labels: Production. Keep one of them and try again.
```

#### Nævn en post på to måder

En post kan nævnes på to måder: ved sit ID-felt (`monitorId`) eller ved relationen (`"monitor": { "_id": "…" }`), som er det, dashboardets formularer sender. Send en af dem. Hvis en forespørgsel sender begge, skal de nævne den samme post: en forespørgsel, hvor de to ikke stemmer overens — to forskellige ID'er, eller et ID og en tom værdi — afvises med en `400`, der nævner begge felter:

```text
Conflicting Monitor references were provided. monitorId and monitor are names for the same field and must hold the same value: send only one of them, or the same id in each.
```

Begge navne kontrolleres på samme måde. Reglerne for den post, du nævner, gælder, uanset hvilket navn du sender den under: en statussidegruppes overordnede gruppe skal ligge på samme statusside, en statusside tager højst tre headerlinks, og en gruppes navn skal være unikt på dens statusside.

#### Navne, som en anden post allerede har

Teams, etiketter, vagtpolitikker og vagtplaner har hver deres eget navn i et projekt, uanset store og små bogstaver og mellemrum: `Primary`, ` primary` og `PRIMARY` er ét navn. En oprettelse, eller en opdatering, der omdøber en af dem, til et navn, som en anden af samme slags har, afvises med en `400`, der siger det:

```text
There is already an on-call policy called Primary in this project. Pick another name.
```

Mange andre slags har også deres eget navn, fx hændelsesalvorligheder, monitorstatusser, statussider og arbejdsgange, og afviser et navn, der er taget, på samme måde, både ved en oprettelse og ved en omdøbning:

```text
Incident Severity with the same name already exists.
```

Ud over meddelelsen indeholder hver sådan afvisning en `refusalCode`, der siger, hvad der har navnet. Kend afvisningen på den kode, ikke på sætningen, som kan blive omformuleret:

- `"refusalCode": "name_taken"`: en post i drift har det. Intet blev skrevet, så den samme anmodning kan sendes igen, så snart den post opgiver navnet: Terraform-provideren spørger igen i op til 30 sekunder.
- `"refusalCode": "name_taken_by_archived"`: kun en arkiveret post har det. Fjern den post fra arkivet, eller vælg et andet navn: det hjælper ikke at sende anmodningen igen, og Terraform-provideren gør det ikke.

Hver sådan afvisning har også `takenById`, ID'et på den post, der har navnet, når din nøgle må læse den, så et program kan åbne den post eller importere den til Terraform i stedet for at lede efter den. Om en post, din nøgle ikke må læse, siger afvisningen kun, at navnet er taget.

En opdatering, der sender en posts eget navn igen, uanset store og små bogstaver, er ingen omdøbning, så poster, der før delte et navn, stadig kan ændres og omdøbes, så de adskiller sig, men aldrig til en anden posts navn. For teams, etiketter, vagtpolitikker og vagtplaner svarer `GET /api/shared-names/team` (eller `label`, `on-call-policy`, `on-call-schedule`) på, hvilke der deler et navn: `{"groups": [["<id>", "<id>"]]}`, hvor hver gruppe er de ID'er, din nøgle må læse, på poster, hvis navne læses ens. Arkiverede etiketter og vagtpolitikker er udeladt.

Et projekt, der kræver unikke navne, som et nyt projekt gør, holder de fleste andre slags, du navngiver, til samme regel, blandt dem monitorer, monitorgrupper, sonder, skabeloner, API-nøgler og pipelines, med de samme koder. Projektets `requireUniqueNames` siger, om det gør, og en Projektejer eller Projektadministrator ændrer det under projektindstillingerne i dashboardet:

```text
Another monitor in this project is already called API Health Check, and the project requires unique names. Pick another name.
```

Poster, der delte et navn, før projektet krævede unikke navne, beholder det, indtil de omdøbes, og én opdatering kan ikke give flere poster af samme slags det samme navn. `GET /api/unique-names/check?tableName=Monitor&name=API%20Health%20Check` svarer på, om et navn er taget, før du sender det, og `GET /api/unique-names/duplicates` viser de navne, projektet har mere end én gang, slags for slags. `GET /api/shared-names/Monitor`, eller tabelnavnet for enhver anden slags, indstillingen gælder for, svarer på, hvilke af dens poster der deler et navn, sådan som dashboardets lister markerer dem: `{"groups": [["<id>", "<id>"]], "createdAt": {"<id>": "<date>"}}`, hvor hver gruppe er to eller flere poster, din nøgle må læse, med hvornår hver blev oprettet. Arkiverede poster grupperes for sig, adskilt fra posterne i drift.

#### Værdier, som en anden post allerede har

Nogle værdier, der ikke er et navn, hører også til én post hver: en statussides, et dashboards eller en formulars domæne, et projektdomæne, en værts eller en Kubernetes-klynges identifikator og en API-nøgles tilladelse, blandt andre. En oprettelse, eller en opdatering, der ændrer en af dem, til en værdi, som en anden post har, afvises med en `400`, der siger det:

```text
Status Page Domain with the same fullDomain already exists.
```

Ud over meddelelsen indeholder afvisningen en `refusalCode`, der siger, hvad der har værdien, og et `field`, der navngiver det felt, hvis værdi er taget, fx `"field": "fullDomain"`. En værdi af flere felter tilsammen kommer uden `field`. Kend afvisningen på koden, ikke på sætningen, som kan blive omformuleret:

- `"refusalCode": "value_taken"`: en post i drift har den. Intet blev skrevet, så den samme anmodning kan sendes igen, så snart den post opgiver værdien: Terraform-provideren spørger igen i op til 30 sekunder. Koden står også for en nøgle, som et andet projekt har haft før, f.eks. en monitors hemmelige nøgle: vælg så en anden.
- `"refusalCode": "value_taken_by_archived"`: kun en arkiveret post har den. Fjern den post fra arkivet, eller vælg en anden værdi: det hjælper ikke at sende anmodningen igen, og Terraform-provideren gør det ikke.

En opdatering, der sender en posts egen værdi igen, uanset store og små bogstaver, er ingen ændring, så poster, der før havde en værdi sammen, stadig kan ændres og få hver deres værdi.

### Kontakter

Et felt, der er til eller fra - `isEnabled`, `isVisibleOnStatusPage`, `isArchived` og ethvert andet `true`- eller `false`-felt - tager `true` eller `false`. Tekst og tal, som databasen læser som en af dem, tages som den værdi, på samme måde for API'et, Terraform og arbejdsgange: `"true"`, `"yes"`, `"on"`, `"1"` og `1` er `true`, og `"false"`, `"no"`, `"off"`, `"0"` og `0` er `false`, uanset store og små bogstaver. Alt, hvad OneUptime gør med posten, behandler den også som den værdi: en vedligeholdelseshændelse, der sendes med `"isVisibleOnStatusPage": "true"`, viser sine billeder på statussiden, og `"isEnabled": "false"` slår en ressource fra under dens abonnement, ligesom `false` gør. Enhver anden værdi, som `"maybe"`, `""` eller `2`, afvises med en `400`, der nævner feltet:

```text
isVisibleOnStatusPage must be true or false.
```

En opdatering, der skriver en posts værdier, som de allerede er, ændrer intet: den starter ikke postens **On Update**-arbejdsgange, sender ikke liveopdateringer og tilføjer ikke en post i auditloggen. `false` skrevet over `false` tæller som den samme værdi, og det samme gør `"false"` skrevet over `false`, et tal skrevet som tekst, et tidspunkt skrevet som samme øjeblik i et andet format og etiketter skrevet som de samme etiketter i vilkårlig rækkefølge. Når en opdatering ændrer nogle værdier og skriver andre tilbage, som de er, viser dens auditlogpost kun de værdier, der ændrede sig, og en arbejdsgangs **Felter, der holdes øje med** hører kun dem.

### Værdier skrevet som JSON

Nogle felter indeholder en JSON-værdi med sin egen form, såsom et vagtplanlags `rotation` og `restrictionTimes`; API-referencen viser hver form under sine datatyper. OneUptime læser kun nøglerne i den form, så en værdi, der udelader nøglen, der siger, hvad den betyder, staver den nøgle på en anden måde eller giver den en værdi, OneUptime ikke kender, afvises med en `400`, der nævner nøglen, i stedet for at blive gemt som en værdi, der intet gør:

```text
restrictionTimes.value.restrictionType is missing. Set it to None (on call around the clock), Daily or Weekly.
```

En nøgle, der omdøbes, læses fortsat under sit gamle navn: et lags begrænsningstype skrives under `restrictionType` eller under den ældre stavemåde `restictionType`, og et svar angiver begge. Den ældre stavemåde er forældet i svar: de angiver den indtil den første hovedversion, der udgives den 1. juni 2027 eller senere. Skrivninger læser den altid.

En værdi bliver også taget på ordet. Et lags ugentlige tidsrum har vagt de dage, det nævner, så dets `startTime` og `endTime` skal falde på dets `startDay` og `endDay` i vagtplanens tidszone. Et tidsrum, der er dateret på andre dage, afvises med en `400`, der nævner tidsrummet og giver et tidspunkt på den nævnte dag, der kan sendes i stedet:

```text
restrictionTimes.value.weeklyRestrictionTimes[0].startTime is 2026-01-07T08:00:00.000Z, a Wednesday in Europe/Warsaw, the schedule's time zone, but its startDay is Monday. A window is on call on the days it names: date its startTime on a Monday, such as 2026-01-05T08:00:00.000Z, or set its startDay to Wednesday.
```

En vagtregels `workingHours` og et monitorkriteriums `activeHours` indeholder ugentlige tidsrum af samme form og holdes fast på deres dage på samme måde: i reglens `workingHoursTimezone` eller kriteriets `activeHoursTimezone`. Et kriteriums afvisning nævner kriteriet først. En regels lyder:

```text
workingHours.value.weeklyRestrictionTimes[0].startTime is 2026-01-07T08:00:00.000Z, a Wednesday in Europe/Warsaw, the rule's time zone, but its startDay is Monday. A window of working hours is on the days it names: date its startTime on a Monday, such as 2026-01-05T08:00:00.000Z, or set its startDay to Wednesday.
```

Et SLO's og en statussides `serviceHours` indeholder de samme tidsrum og holdes fast på deres dage i `serviceHoursTimezone`. `null` måler døgnet rundt, og en servicetid, der aldrig åbner, afvises.

### Hvor et projekt blev købt

Et projekts forhandler, forhandlerabonnement og forhandlerlicens (`resellerId`, `resellerPlanId`, `resellerLicenseId` og relationerne `reseller` og `resellerPlan`) sættes alene af OneUptime: når et projekt oprettes med en forhandlers kampagnekode, og når forhandleren ændrer abonnementet. En oprettelse eller ændring af et projekt, der sender en af dem, afvises med en `400`, der nævner feltet, uanset hvem der sender den:

```text
User is not allowed to create on resellerId column of Project. No permission allows it: the column is set by the server, not by a request.
```

### Hvem der oprettede en post

OneUptime registrerer, hvem der oprettede en post — og hvem der arkiverede den, løste den, kvitterede for den eller udløste den — ud fra selve forespørgslen: den person, der er logget ind, eller ingen, når forespørgslen kommer med en API-nøgle eller fra en arbejdsgang. Disse felter (`createdByUserId` og de andre felter, der ender på `ByUserId`, med deres relationer som `createdByUser`) er skrivebeskyttede, og det samme er tidspunktet, hvor en post blev arkiveret eller løst (`archivedAt`, `markedAsResolvedAt`, `markedAsArchivedAt`): at slå `isArchived` eller `isResolved` til registrerer, hvem der gjorde det og hvornår, og at slå det fra rydder begge. At sende en kontakt, som den allerede står, beholder, hvem der slog den om, og hvornår.

API-referencen markerer disse felter som skrivebeskyttede. En værdi, en forespørgsel sender for et af dem ved siden af andre ændringer, ignoreres, så resten af ændringen går igennem; en opdatering, der ikke sender andet, afvises med en besked, der nævner felterne. Poster, som OneUptime selv opretter på vegne af nogen — en note, der er sendt fra Slack eller Microsoft Teams, en konto, der er oprettet via en invitation — nævner den person.

### Felter, som kun OneUptime skriver

Nogle felter skrives alene af OneUptime: hvornår en telemetrimonitor sidst kørte og næste gang kører, hvad en agent sidst rapporterede, en SLA's frister, hvornår en SCIM-klienthemmelighed holder op med at virke. API-referencen markerer dem som skrivebeskyttede og udelader dem fra bodyen ved oprettelse og opdatering. En oprettelse, der sender et af dem — som en kopi af en post, du har læst, gør — går igennem uden feltet, og den nye post får OneUptimes værdi. En opdatering, der sender et af dem, afvises, og svaret nævner hvert af disse felter, som den sendte:

```text
User is not allowed to update on telemetryMonitorLastMonitorAt column of Monitor. No permission allows it: the column is changed by the server, not by a request.
```

Udelad disse felter i en opdatering. De få, som en person ændrer, har deres egen forespørgsel: at udskifte en SCIM-klienthemmelighed sætter, hvornår den holder op med at virke, og `POST /api/host/:id/try-collector-config-again` sender den collector-konfiguration, der mislykkedes på en vært, til værten igen. Et felt, som både du og OneUptime ændrer, såsom en posts `labels`, som etiketregler føjer etiketter til, sætter du selv som før.

En oprettelse, der udelod et felt, nævner det i svarets header `X-OneUptime-Fields-Left-Out`, med felterne adskilt af kommaer; et svar, hvor intet er udeladt, har ingen sådan header. CLI'en skriver felterne i en note, MCP-serverens svar oplister dem i `fieldsLeftOut`, og Terraform-provideren viser dem i en advarsel.

### Tilføje elementer til en liste og fjerne dem

En ændring kan tilføje poster til en liste eller fjerne nogle uden at sende hele listen: `addToList` og `removeFromList` nævner de ID'er, der skal tilføjes og fjernes, liste for liste. Hvert element, som ændringen ikke nævner, bliver, også et, som en anden eller en etiketregel tilføjer i samme øjeblik:

```json
{
  "data": { "name": "Checkout API" },
  "addToList": { "labels": ["<label-id>"] },
  "removeFromList": { "labels": ["<other-label-id>"] }
}
```

Sendt til `PUT /api/monitor/<id>` omdøber dette monitoren, tilføjer én etiket til den og fjerner en anden. Udelad `data`, når ændringen kun tilføjer og fjerner elementer. Et element er postens ID eller et objekt med dens `_id`, som i `data`, og at tilføje et element, som listen allerede indeholder, eller fjerne et, den ikke indeholder, ændrer intet.

De lister, en ændring kan nævne, er dem, den fulde API-reference oplister under `addToList` for ressourcens `PUT`-forespørgsel. En ændring lavet på denne måde kontrolleres, som hele den liste, den efterlader, ville blive det, efter reglerne ovenfor: din tilladelse til at ændre listen, at hver post, den tilføjer, er en af dit projekts poster, som du må læse, og de etiketter, som en tilladelse begrænset til etiketter holder fast i. En liste, der sendes både hel, i `data`, og i `addToList` eller `removeFromList`, afvises med en `400`:

```text
labels is both in data and in addToList or removeFromList. Send the whole list in data, or the entries to add and take off in addToList and removeFromList.
```

Terraform- og Crossplane-providerne ændrer en posts etiketter på denne måde, så en etiket, som en regel tilføjer, mens de kører, bliver: se [Etiketter og andre lister, som OneUptime selv tilføjer til](/docs/terraform/complete-guide#etiketter-og-andre-lister-som-oneuptime-selv-tilføjer-til).

## Tilstande og episoder

### Den tilstand, en ny post starter i

En hændelse, en advarsel, en hændelsesepisode og en advarselsepisode kan oprettes i en hvilken som helst af dit projekts tilstande, som feltet **Indledende tilstand** i deres oprettelsesformularer gør: send `currentIncidentStateId` (hændelser og hændelsesepisoder) eller `currentAlertStateId` (advarsler og advarselsepisoder), eller relationen. Posten starter i den tilstand, og dens tilstandstidslinje begynder med den. Udelader du den, starter den i dit projekts oprettelsestilstand, den, der er markeret med `isCreatedState` — eller, for en hændelse, der erklæres ud fra en skabelon med en indledende tilstand, i skabelonens. En tilstand fra et andet projekt afvises som enhver anden post. Terraforms `current_incident_state_id` og `current_alert_state_id` virker på samme måde. En post, der oprettes i din kvitteret-tilstand eller senere, tilkalder ingen, og en, der oprettes løst, bliver desuden hverken grupperet, afhjulpet automatisk eller undersøgt af AI og får ingen kanal i Slack eller Microsoft Teams — se [Erklæret allerede kvitteret eller løst](/docs/incidents/declaring-incidents#erklæret-allerede-bekræftet-eller-løst).

### Ændre en posts tilstand

En posts tilstand ændres med en række i dens tilstandstidslinje - `POST /api/incident-state-timeline`, `/api/alert-state-timeline`, `/api/incident-episode-state-timeline`, `/api/alert-episode-state-timeline` eller `/api/scheduled-maintenance-state-timeline` - eller med en opdatering, der skriver dens aktuelle tilstand (`currentIncidentStateId`, `currentAlertStateId`, `currentScheduledMaintenanceStateId` eller relationen), hvilket registrerer samme række. Uanset hvad gælder én regel for skiftet, for en episode som for en hændelse, en advarsel eller en vedligeholdelseshændelse: en tilstand, der ligger før postens aktuelle i dit projekts rækkefølge, afvises, før noget gemmes, og det samme gør den tilstand, den allerede er i:

```text
Episode cannot transition to Acknowledged state from Resolved state because Acknowledged is before Resolved in the order of incident states.
```

En tilstand, der er sat ved en fejl, rettes ved at slette dens række fra postens tilstandstidslinje. Se [Rækkefølgen er en reel begrænsning](/docs/incidents/states-and-severities#rækkefølgen-er-en-reel-begrænsning-ikke-en-visningspræference).

### Den episode, en hændelse eller advarsel er i

En hændelses `incidentEpisodeId` og en advarsels `alertEpisodeId` — og deres relationer `incidentEpisode` og `alertEpisode` — nævner den seneste episode, den blev tilføjet til og stadig er medlem af, eller intet. De er skrivebeskyttede: OneUptime sætter dem ud fra episodens medlemmer. For at sætte en hændelse ind i en episode opretter du et Incident Episode Member (`POST /api/incident-episode-member` med `incidentEpisodeId` og `incidentId`); for at tage den ud sletter du det medlem, og hændelsen nævner så den seneste episode, den stadig er i, eller ingen. Advarsler virker på samme måde via Alert Episode Members (`/api/alert-episode-member`, med `alertEpisodeId` og `alertId`). Grupperingsregler tilføjer hændelser og advarsler til episoder på samme måde. En oprettelse eller opdatering af en hændelse eller advarsel, der sender dens episode, afvises, uanset hvem der sender den — API'et, Terraform, MCP-værktøjerne eller en arbejdsgang. I Terraform kan `incident_episode_id` og `alert_episode_id` læses, men ikke sættes; ressourcerne `oneuptime_incident_episode_member` og `oneuptime_alert_episode_member` styrer medlemskabet.

## Hvad en forespørgsel kan nå

### Ændre eller slette en post, du ikke må læse

En ændring eller sletning når kun de poster, API-nøglen - eller den person, der er logget ind - må læse. En post uden for dens etiketter eller ejere, bag en blokering af læsning, eller læst via en anden post, den ikke må læse (en hændelses note, en statussides meddelelse), kan heller ikke ændres eller slettes. En tilladelse til at ændre eller slette en slags post virker sammen med tilladelsen til at læse den, og en til at ændre en hændelses noter sammen med en til at læse hændelser.

En forespørgsel, der ændrer eller sletter én post ud fra dens ID - `PUT /api/<resource>/<id>` eller `POST /api/<resource>/<id>/update-item`, `DELETE /api/<resource>/<id>` eller `POST /api/<resource>/<id>/delete-item` - og intet når, svarer:

- `404`, når posten ikke findes, ligger i et andet projekt eller er en, du ikke må læse - samme svar i hvert tilfælde:

```text
Incident not found.
```

- `422`, når du må læse posten, men ikke ændre eller slette den, med begrundelsen:

```text
You do not have permission to update this incident.
```

En sletning, der ikke nåede noget, svarede tidligere `200`. Opdateringer og sletninger via forespørgsel, som en arbejdsgangs opdaterings- og sletningstrin, svarer med, hvor mange poster de ændrede, `0` når de ikke nåede nogen. Terraform læser en `404` ved `terraform destroy` som en ressource, der allerede er væk.

Telemetri følger samme regel. En sletning af logs, traces, metrikker, undtagelser, profiler eller sessionsoptagelser når rækkerne for de ressourcer - tjenester, værter, klynger og lignende -, hvis telemetri du både må læse og slette, og foretages ét projekt ad gangen: en forespørgsel på tværs af alle dine projekter afvises. En sletning af én række ud fra dens ID, der intet når, svarer `404` eller `422` som ovenfor.

### Ændringer foretages ét projekt ad gangen

En opdatering eller sletning af et projekts poster foretages i det projekt, forespørgslen nævner: headeren `tenantid` eller, for en API-nøgle, nøglens eget projekt. En opdatering eller sletning fra en indlogget bruger, der ikke nævner noget projekt, eller som spørger på tværs af alle brugerens projekter med headeren `is-multi-tenant-query`, afvises med `400`:

```text
Changes to incidents are made in one project at a time. Please pass the project ID in the 'tenantid' header.
```

En sådan forespørgsel fejlede tidligere med `500`. Læsninger må stadig spørge på tværs af alle dine projekter.

### Læs én post ud fra dens ID

En læsning af én post ud fra dens ID - `POST /api/<resource>/<id>/get-item` - svarer `404`, når posten ikke findes, ligger i et andet projekt eller er en, du ikke må læse, samme svar i hvert tilfælde:

```text
Incident not found.
```

Tidligere svarede den `200` med en tom body. En liste (`get-list`) og en optælling svarer stadig `200` med de poster, du må læse, ingen når der ikke er nogen. Terraform-provideren læser en `404` ved opdatering som en ressource, der er væk, og fjerner den fra state, så næste plan opretter den igen: giv den API-nøgle, den bruger, tilladelserne og etiketterne til at læse hver ressource, den styrer. MCP-værktøjerne svarer på en `404` med en fejl, der peger på det tilsvarende listeværktøj, og CLI'en afslutter med koden `3`.

### Billeder i en posts Markdown

Et billede, der er indsat i Markdown, som et skærmbillede i en hændelses beskrivelse, et brugerdefineret Markdown-felt eller en note, er en privat fil. Dets adresse (`/file/image/access-token/...`) åbner det kun for en person, der er logget ind i projektet og må læse en post, der viser det, eller som tilføjede det, så en API-nøgle læser det i stedet gennem den post, der viser det:

```bash
curl 'https://oneuptime.com/api/incident/<incident ID>/markdown-files' \
  -H "ApiKey: $ONEUPTIME_API_KEY"
```

Posten læses som nøglen, sådan som `get-item` læser den: Nøglen skal have tilladelse til at læse den og dens etiketter. Svaret indeholder hvert billede, postens Markdown viser, i den rækkefølge det viser dem: dets `name`, `mimeType`, `sizeInBytes`, dets data i `base64`, et `contentId` til en indlejret vedhæftning i en e-mail, de `urls`, Markdown viser det med, og de `fields`, det står i. Under `leftOut` står de filer, Markdown viser, som ikke udleveres, hver med en `reason`:

```json
{
  "files": [
    {
      "name": "screenshot.png",
      "mimeType": "image/png",
      "sizeInBytes": 48213,
      "base64": "iVBORw0KGgoAAAANSUhEUgAA...",
      "contentId": "image-3f9a1c0d5e7b2a4c6d8e0f12",
      "urls": ["https://oneuptime.com/file/image/access-token/9e1c..."],
      "fields": ["description"]
    }
  ],
  "leftOut": [
    {
      "name": "diagram.svg",
      "urls": ["https://oneuptime.com/file/image/access-token/4b7d..."],
      "fields": ["description"],
      "reason": "NotAPicture",
      "message": "Only pictures such as PNG, JPEG, GIF and WebP are handed out. An SVG can carry script, so it is left out."
    }
  ]
}
```

Kun billeder, der er uploadet til postens eget projekt, udleveres, op til 20 og 10 MB i alt, og aldrig en SVG. Hver slags post med Markdown har den samme anmodning, som `/api/incident-public-note/<id>/markdown-files` eller `/api/alert/<id>/markdown-files`. En post, der ikke findes, eller som nøglen ikke må læse, svarer `404`, som `get-item` gør, og `422`, når nøglen slet ikke må læse den slags post. En arbejdsgang læser de samme billeder med [Hent filer fra Markdown](/docs/workflows/components#get-files-from-markdown) og de filer, en post indeholder, som en notes vedhæftninger og dens brugerdefinerede filfelter, med [Hent vedhæftninger fra post](/docs/workflows/components#get-attachments-from-record).

## Den fulde endpoint-reference

Hver ressource, hvert endpoint og hvert felt står i [OneUptime API-referencen](/reference). Den findes på flere sprog: dit sprog hentes fra din browser, og du kan til enhver tid skifte med vælgeren øverst på siden.

## Fejlfinding

:::details Hver forespørgsel svarer 400 Invalid API Key
Headeren `ApiKey` er tom, er ikke en nøgle eller nævner en nøgle, der er udløbet eller nulstillet. Find nøglen under **Projektindstillinger → Avanceret → API-nøgler** på, hvordan den ender, og tjek dens dato under **Udløber**. En nøgle, du ikke længere har, kan ikke vises igen: nulstil den på dens side for at få en ny.
:::

:::details Hver forespørgsel svarer 402 Payment Required
I OneUptime Cloud virker API-nøgler kun, mens projektet er på abonnementet **Growth** eller derover. Nøglerne bevares og virker igen, som de er, så snart projektet er tilbage på abonnementet: se [API-nøgler og SCIM under deres abonnement](#api-nøgler-og-scim-under-deres-abonnement).
:::

:::details Hver forespørgsel svarer 422 You do not have permission
API-nøglen har ingen tilladelse til den slags post. En nøgle oprettet med **Vælg tilladelser senere** kan intet, før den får en: åbn den under **Projektindstillinger → Avanceret → API-nøgler**, og klik derefter på **Tilføj rolle** eller **Tilføj tilladelse**. Beskeden nævner de tilladelser, der ville lade forespørgslen komme igennem, og hvem der kan give en.
:::

:::details En post, jeg kan se i dashboardet, svarer 404
API-nøglen læser kun det, dens tilladelser og deres etiketter når, og en nøgle kan nå mindre end din egen konto. Giv nøglen en tilladelse, der når posten: se [Læs én post ud fra dens ID](#læs-én-post-ud-fra-dens-id).
:::

:::details En opdatering svarer 400 Invalid request body
En opdatering sender de felter, der skal ændres, inden i `data`, som `{ "data": { "name": "New name" } }`. En body uden det afvises i stedet for at svare `200` og ikke ændre noget:

```text
Invalid request body. The update payload should be an object of the form { "data": { ...fields to update... } }.
```
:::

:::details En skrivning svarer 400 og nævner et felt og et ID
ID'et nævner en post i et andet projekt, en, der ikke findes, eller en, som dine tilladelser ikke når. Se [Poster, som en forespørgsel nævner](#poster-som-en-forespørgsel-nævner).
:::

## Næste trin

:::cards
- [Brugere, teams og tilladelser](/docs/permissions/index): Hvad en API-nøgles tilladelser og etiketter når.
- [Terraform-provider](/docs/terraform/index): Styr OneUptime-ressourcer som kode via det samme API.
- [OneUptime-CLI](/docs/cli/index): Kald API'et fra din terminal og dine scripts.
- [MCP-server](/docs/ai/mcp-server): Lad AI-assistenter arbejde med dit projekt.
:::
