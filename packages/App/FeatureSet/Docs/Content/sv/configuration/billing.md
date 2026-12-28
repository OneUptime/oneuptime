# Fakturering och användning

I OneUptime Cloud betalar ett projekt för sin plan, per användare, och för det som det använder: telemetri, aktiva monitorer och de meddelanden och det AI-arbete som det betalar från förbetalda saldon. Den här sidan visar var du ser och ändrar var och en av dem, och vem som får göra det. En självhostad installation har ingen fakturering och inga av de här sidorna.

:::cards
- [Din plan och dina platser](#din-plan-och-dina-platser): Vad planen kostar och vem som räknas som en plats.
- [Betalningsmetoder](#betalningsmetoder): Kortet som dina fakturor debiteras.
- [Fakturor](#fakturor): Betala dem, ladda ner dem och se vad du har använt.
- [Förbetalda saldon](#förbetalda-saldon): Meddelanden och AI, påfyllda manuellt eller automatiskt.
:::

## Vad ett projekt betalar för

```mermaid title="Vad ett projekt i OneUptime Cloud betalar för"
flowchart TB
    project["Ditt projekt"] --> plan["Planen: ett pris<br/>per användare<br/>och månad"]
    project --> usage["Efter användning:<br/>telemetri<br/>och monitorer"]
    project --> balances["Förbetalda<br/>saldon:<br/>meddelanden<br/>och AI"]
    plan --> invoices["Fakturor,<br/>debiterade<br/>din betalningsmetod"]
    usage --> invoices
    balances --> recharge["Påfyllda från<br/>samma kort"]
```

| Vad | Hur det prissätts |
| --- | --- |
| Planen | Ett pris per användare och månad, fakturerat månadsvis eller årsvis. Varje person i projektet är en plats. |
| Telemetri | $0.10 per inmatad GB, med 15 dagars lagring. Längre lagring kostar mer, och lagring kortare än 7 dagar faktureras som 7 dagar: se [Vad lagring kostar](/docs/telemetry/data-retention#vad-lagring-kostar). |
| Sessionsuppspelningar | $2 per GB, med 15 dagars lagring. Bara på Growth-planen och högre planer: på en lägre plan spelas inget in, och inget faktureras. |
| Aktiva monitorer | $1 per monitor och månad. Alla monitorer utom manuella är aktiva, även när de är avstängda. |
| SMS, samtal, WhatsApp och Telegram | Betalas från projektets saldo när varje meddelande skickas. |
| OneUptime AI | Betalas från projektets AI-krediter, om den inte körs på din egen LLM-leverantör. |

[Prissidan](https://oneuptime.com/pricing) jämför planerna.

## Innan du börjar

- **OneUptime Cloud.** Avsnittet **Fakturering och fakturor** i **Projektinställningar** finns bara i OneUptime Cloud och är hopfällt från början: klicka på rubriken för att öppna det.
- **En roll som får läsa faktureringen.** Projektägare, personer med **Manage Billing** och de tre faktureringsrollerna läser alla faktureringssidor. Se [Vem får göra vad](#vem-får-göra-vad).

## Din plan och dina platser

Gå till **Projektinställningar → Fakturering och fakturor → Fakturering**. Kortet **Aktuell plan** visar projektets plan och priset per användare, och **Platser**: en för varje person i projektet.

En person räknas som en plats från det att du bjuder in personen, redan innan den accepterar, tills du tar bort den. För att ändra antalet platser bjuder du in eller tar bort personer: se [Bjud in personer](/docs/permissions/inviting-people).

## Byt plan

:::steps
### Lägg till en betalningsmetod först

Ett planbyte kräver en betalningsmetod. Utan en öppnar **Byt plan** i stället **Add a Payment Method**: se [Betalningsmetoder](#betalningsmetoder).

### Klicka på Byt plan

Klicka på **Byt plan** på kortet **Aktuell plan**. Planerna öppnas med den period som projektet faktureras för; växla mellan **Månadsvis** och **Årsvis** för att se de andra priserna.

### Välj planen

Varje plan visar sitt pris per användare, och **Aktuell plan** markerar den som projektet har. Anteckningen under planerna säger vad som händer med din provperiod: **Din gratis provperiod fortsätter** så länge projektet fortfarande är i sin provperiod, och **Att byta plan startar ingen gratis provperiod** när det inte längre är det.

### Spara ändringen

Klicka på **Spara ändringar**. En betald plan faktureras från det ögonblick du byter till den, och varje person du bjuder in på den faktureras när du bjuder in personen.
:::

API-nycklar kräver Growth-planen eller en högre plan, och under Scale-planen tar SCIM-anslutningar bara bort personer. En plan som stoppar dem säger hur många innan du väljer den, och sidan **Fakturering** visar **Ingår inte i det här abonnemanget** så länge de är stoppade. Ingenting tas bort: de fungerar igen på en plan som innehåller dem.

Åsidosättningar av lagringstid som fortfarande är angivna gäller även under Scale-planen, och telemetri faktureras för de dagar de anger. Du kan [ta bort dem](/docs/telemetry/data-retention#när-planen-eller-licensen-inte-längre-omfattar-åsidosättningar) på alla planer.

> [!NOTE]
> Köpte du OneUptime via en återförsäljare eller en molnmarknadsplats (AWS Marketplace, Microsoft Marketplace, Google Cloud Marketplace eller Vercel Marketplace)? Sidan **Fakturering** säger det. En återförsäljare byter din plan åt dig, och en marknadsplats fakturerar projektets plan och användning på din molnfaktura.

## Betalningsmetoder

Kortet **Betalningsmetoder** listar projektets kort. Fakturor debiteras automatiskt standardkortet.

:::steps
### Klicka på Lägg till betalningsmetod

Klicka på **Lägg till betalningsmetod** på kortet **Betalningsmetoder**.

### Ange kortet

Ange betalningsuppgifterna och klicka på **Save payment method**. Metoden du lägger till blir standard, och när du lägger till en slås betalning efter användning på. Det ändrar inte din plan.
:::

- **Ange som standard** gör en annan metod i listan till den som fakturor och prenumerationsförnyelser debiteras på.
- Projektet behåller minst en betalningsmetod: lägg till en annan innan du tar bort den sista.

## Faktureringsadress och faktura-e-post

Kortet **Företagsuppgifter / faktureringsadress** innehåller det som dina fakturor säger om dig. Klicka på **Uppdatera** och fyll i två steg:

| Steg | Fält |
| --- | --- |
| **Faktureringsadress** | **Företagsuppgifter / faktureringsadress**: företagets juridiska namn, adress och moms- eller skatte-ID. **Land**: ditt faktureringsland. |
| **Fakturor** | **E-post för ekonomi/redovisning**: dit fakturor, kvitton och faktureringsmeddelanden skickas, flera adresser åtskilda med kommatecken. **Skicka fakturor via e-post**: skicka varje faktura dit så snart den utfärdas, och fakturan för en påfyllning när den är betald. |

## Fakturor

**Projektinställningar → Fakturering och fakturor → Fakturor** listar projektets fakturor, var och en med **Fakturanummer**, **Fakturadatum**, **Belopp** och **Fakturastatus**.

- **Betala faktura** betalar en faktura som fortfarande är obetald.
- **Ladda ner** öppnar fakturan som PDF. På en faktura som fortfarande är obetald finns den i radens meny **⋯**.

När din bank fortfarande behandlar en betalning säger OneUptime det: vissa banker tar upp till 2 dagar på sig att bekräfta en kortbetalning, och fakturan uppdateras av sig själv. Betala den inte igen.

## Användningshistorik

**Projektinställningar → Telemetri och APM → Användning** visar hur mycket telemetri projektet har skickat, per dag, signal och resurs: se [Telemetrianvändning](/docs/telemetry/usage). På OneUptime Cloud visar dess lista **Användningshistorik för telemetri** också vad varje dag kostade, en rad per produkt, tjänst och dag:

| Kolumn | Vad den visar |
| --- | --- |
| **Produkt** | Loggar, spårningar, metriker och de andra typerna av telemetri. |
| **Dag** | Dagen den skickades. |
| **Tjänst** | Tjänsten, eller värden, klustret eller den andra resursen som skickade den. |
| **Inmatad data (i GB)** | Hur mycket som kom in. |
| **Datalagring (i dagar)** | Hur länge den lagras: genomsnittet, när en del av den lagras längre än resten. Varje post faktureras för de dagar den sparas. |
| **Total kostnad** | Vad den kostade, i amerikanska dollar. |

En dags användning visas när dagen är slut, senast omkring 08:00 UTC nästa dag. Filtrera efter **Produkt**, **Dag** eller **Tjänst** för att hitta det som har växt.

För att skicka mindre kastar ett [drop-filter](/docs/telemetry/drop-filters-and-scrub-rules) de loggar och spans du aldrig läser innan de lagras, och det som det kasserar faktureras inte. Innan du sparar ett säger dess formulär hur mycket av det senaste dygnets telemetri det matchar, och vad det skulle ta från de monitorer, instrumentpaneler, SLO:er och Säkerhetshändelser som läser samma poster: se [Vad ett filter skulle ta](/docs/telemetry/drop-filters-and-scrub-rules#vad-ett-filter-skulle-ta).

## Förbetalda saldon

SMS, samtal, WhatsApp- och Telegram-meddelanden betalas från projektets saldo, och OneUptime AI från dess AI-krediter. Du fyller på vart och ett i förväg:

| Saldo | Var |
| --- | --- |
| SMS, samtal, WhatsApp och Telegram | **Projektinställningar → Aviseringar → Aviseringskanaler** |
| OneUptime AI | **Projektinställningar → AI → AI-krediter** |

:::steps
### Fyll på nu

Klicka på **Fyll på saldo** på sidans kort **Aktuellt saldo**. Ange ett belopp från $20 till $1,000 och klicka på **Fyll på saldo**. Beloppet debiteras projektets kort.

### Eller låt det fylla på sig självt

Klicka på **Redigera Automatisk påfyllning** på kortet **Automatisk påfyllning** och slå på **Aktivera automatisk påfyllning**. Den är avstängd från början. När den är påslagen lägger OneUptime till $20 varje gång saldot sjunker till $10, eller de belopp du väljer.
:::

När ett saldo inte räcker skickas inte meddelandet, eller så stoppas OneUptime AI, och Projektägare får ett e-postmeddelande. Se [När ett larm inte skickas](/docs/on-call/escalation-rules#när-ett-larm-inte-skickas) och [När AI-krediterna tar slut](/docs/ai/ai-sre#när-ai-krediterna-tar-slut).

## Vem får göra vad

| För att | Krävs |
| --- | --- |
| Läsa faktureringssidorna: planen, fakturor, användning, saldon och betalningsmetoder | Projektägare, **Manage Billing**, **Faktureringsadministratör**, **Faktureringsmedlem** eller **Faktureringstittare** |
| Ladda ner en faktura | Projektägare, Projektadministratör, **Manage Billing**, **Read Invoices**, **Faktureringsadministratör** eller **Faktureringsmedlem** |
| Ändra faktureringsadressen och faktura-e-posten | Projektägare, **Manage Billing**, **Faktureringsadministratör** eller **Faktureringsmedlem** |
| Slå på eller av SMS, samtal, WhatsApp eller Telegram | Projektägare, **Manage Billing** eller **Faktureringsadministratör** |
| Lägga till en betalningsmetod | Projektägare, **Manage Billing** eller **Create Payment Method** |
| Betala en faktura | Projektägare, **Manage Billing** eller **Edit Invoices** |
| Byta plan, fylla på ett saldo eller ändra automatisk påfyllning | Projektägare eller **Manage Billing** |

En knapp som du inte får använda visas låst och säger vem som får. Se [Användare, team och behörigheter](/docs/permissions/index#team) för faktureringsrollerna.

## Inställningar som kräver en plan

I OneUptime Cloud kräver de här administrationsinställningarna en plan. En sida vars plan du inte har visar vad funktionen gör och vilken plan den kräver.

| Inställning | Planen den kräver |
| --- | --- |
| Etiketter | Growth |
| API-nycklar | Growth |
| Dina egna SMTP-servrar och Twilio-konton | Growth |
| Dina egna LLM-leverantörer | Growth |
| Ansluta MCP-klienter | Growth |
| Skapa team | Scale |
| SSO, OIDC och SCIM | Scale |
| Åsidosättningar av lagringstid | Scale |
| Granskningsloggar | Enterprise |

[Sessionsuppspelning](/docs/telemetry/session-replay) och [Produktanalys](/docs/rum/product-analytics) kräver också Growth-planen.

## Säg upp planen

För att sluta betala för platser flyttar du projektet till gratisplanen. Klicka på **Byt till gratisplanen** på kortet **Säg upp planen**: OneUptime berättar vad gratisplanen stoppar, och flyttar projektet när du klickar på **Byt till gratisplanen** igen. Som vid varje planändring krävs en Projektägare eller **Manage Billing**, och en betalningsmetod.

- **Inget tas bort.** Dina övervakningar, incidenter, statussidor och deras historik finns kvar. Funktioner som gratisplanen inte omfattar slutar fungera, och fungerar igen när du byter tillbaka till en plan som omfattar dem.
- **Användning faktureras fortfarande.** Betalning efter användning fortsätter på gratisplanen: telemetrin som dina tjänster skickar, och varje övervakning som inte är en manuell övervakning. Sluta skicka telemetri och ta bort de övervakningar du inte längre behöver för att stoppa även de avgifterna.
- **Frågor om din faktura?** Klicka på **Kontakta support** på samma kort för att skriva till support@oneuptime.com.

Att ta bort projektet stoppar all fakturering och tar bort allt i det för gott, telemetrin inom ett dygn: se [Ta bort projektet](/docs/configuration/project-settings#ta-bort-projektet). Ett projekt som köpts via en återförsäljare sägs upp hos återförsäljaren, och ett som köpts via en molnmarknadsplats på marknadsplatsen.

## Felsökning

:::details "Add a payment method in Project Settings > Billing and Invoices > Billing before using paid monitoring or telemetry"
Ett projekt på Free-planen behöver en betalningsmetod innan det skapar aktiva monitorer eller skickar telemetri, eftersom de betalas efter användning. Lägg till en under [Betalningsmetoder](#betalningsmetoder). Manuella monitorer förblir gratis.
:::

:::details En röd banderoll säger att det finns obetalda fakturor
Ett projekt med obetalda fakturor blir inaktivt och tas bort om de förblir obetalda. Öppna **Fakturor** och klicka på **Betala faktura** på varje som fortfarande är obetald.
:::

:::details En röd banderoll säger att köpet på en marknadsplats har upphört
Köpet på AWS Marketplace, Microsoft Marketplace eller Google Cloud Marketplace som betalade för projektet har sagts upp. Projektet är inaktivt: ingenting i det övervakas, och allt i det finns kvar. En Projektägare eller någon med **Manage Billing** kan fortsätta med det på två sätt. Det fungerar igen direkt, och det som projektet har använt tidigare faktureras inte på nytt.

- **Betala med kort.** Lägg till en betalningsmetod på sidan **Fakturering**, klicka på **Betala med kort** på kortet **Aktuell plan**, välj en plan och klicka på **Spara ändringar**. Planen debiteras kortet från och med då.
- **Köp OneUptime igen** på en av dessa marknadsplatser, och välj det här projektet när du konfigurerar köpet.
:::

:::details Byt plan öppnar Add a Payment Method
Projektet har ingen betalningsmetod ännu. Lägg till en och byt sedan plan.
:::

:::details Listan Användningshistorik för telemetri är tom
Användning räknas per dag, och en dag visas när den är slut, senast omkring 08:00 UTC nästa dag. Ett projekt som inte har skickat telemetri har inga rader.
:::

## Nästa steg

:::cards
- [Projektinställningar](/docs/configuration/project-settings): Allt annat som gäller för hela projektet.
- [Bjud in personer](/docs/permissions/inviting-people): Lägg till de personer som dina platser är till för.
- [Datalagring](/docs/telemetry/data-retention): Behåll telemetri så länge som behövs, och inte längre.
- [Drop-filter och scrub-regler](/docs/telemetry/drop-filters-and-scrub-rules): Sluta betala för telemetri som du inte använder.
:::
