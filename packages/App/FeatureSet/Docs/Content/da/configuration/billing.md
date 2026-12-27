# Fakturering og forbrug

I OneUptime Cloud betaler et projekt for sin plan, pr. bruger, og for det, det bruger: telemetri, aktive monitorer og de beskeder og det AI-arbejde, det betaler fra forudbetalte saldi. Denne side viser, hvor du ser og ændrer hver af dem, og hvem der må. En selvhostet installation har ingen fakturering og ingen af disse sider.

:::cards
- [Din plan og dine pladser](#din-plan-og-dine-pladser): Hvad planen koster, og hvem der tæller som en plads.
- [Betalingsmetoder](#betalingsmetoder): Det kort, dine fakturaer trækkes på.
- [Fakturaer](#fakturaer): Betal dem, download dem, og se, hvad du har brugt.
- [Forudbetalte saldi](#forudbetalte-saldi): Beskeder og AI, genopfyldt manuelt eller automatisk.
:::

## Hvad et projekt betaler for

```mermaid title="Hvad et projekt i OneUptime Cloud betaler for"
flowchart TB
    project["Dit projekt"] --> plan["Planen: en<br/>pris pr.<br/>bruger<br/>pr. måned"]
    project --> usage["Efter forbrug:<br/>telemetri<br/>og monitorer"]
    project --> balances["Forudbetalte<br/>saldi:<br/>beskeder og AI"]
    plan --> invoices["Fakturaer,<br/>trukket på<br/>din betalingsmetode"]
    usage --> invoices
    balances --> recharge["Genopfyldt fra<br/>samme kort"]
```

| Hvad | Hvordan det prissættes |
| --- | --- |
| Planen | En pris pr. bruger pr. måned, faktureret månedligt eller årligt. Hver person i projektet er en plads. |
| Telemetri | $0.10 pr. indtaget GB, med 15 dages opbevaring. Længere opbevaring koster mere, og opbevaring under 7 dage faktureres som 7 dage: se [Hvad opbevaring koster](/docs/telemetry/data-retention#hvad-opbevaring-koster). |
| Session replays | $2 pr. GB, med 15 dages opbevaring. Kun på Growth-planen og højere planer: på en lavere plan optages intet, og intet faktureres. |
| Aktive monitorer | $1 pr. monitor pr. måned. Enhver monitor undtagen en manuel er aktiv, også mens den er slået fra. |
| SMS, opkald, WhatsApp og Telegram | Betales fra projektets saldo, efterhånden som hver besked sendes. |
| OneUptime AI | Betales fra projektets AI-kreditter, medmindre den kører på din egen LLM-udbyder. |

[Prissiden](https://oneuptime.com/pricing) sammenligner planerne.

## Før du går i gang

- **OneUptime Cloud.** Afsnittet **Fakturering og fakturaer** i **Projektindstillinger** findes kun i OneUptime Cloud og er foldet sammen fra start: klik på titlen for at åbne det.
- **En rolle, der må læse faktureringen.** Projektejere, folk med **Manage Billing** og de tre faktureringsroller læser alle faktureringssider. Se [Hvem må hvad](#hvem-må-hvad).

## Din plan og dine pladser

Gå til **Projektindstillinger → Fakturering og fakturaer → Fakturering**. Kortet **Aktuel plan** viser projektets plan og prisen pr. bruger, og **Pladser**: én for hver person i projektet.

En person tæller som en plads, fra du inviterer personen, allerede før den accepterer, indtil du fjerner den. For at ændre antallet af pladser inviterer eller fjerner du folk: se [Inviter personer](/docs/permissions/inviting-people).

## Skift plan

:::steps
### Tilføj først en betalingsmetode

Et planskift kræver en betalingsmetode. Uden en åbner **Skift plan** i stedet **Add a Payment Method**: se [Betalingsmetoder](#betalingsmetoder).

### Klik på Skift plan

Klik på **Skift plan** på kortet **Aktuel plan**. Planerne åbner med den periode, projektet faktureres for; skift mellem **Månedlig** og **Årlig** for at se de andre priser.

### Vælg planen

Hver plan viser sin pris pr. bruger, og **Aktuel plan** markerer den, projektet er på. Noten under planerne siger, hvad der sker med din prøveperiode: **Din gratis prøveperiode fortsætter**, så længe projektet stadig er i sin prøveperiode, og **Et planskift starter ikke en gratis prøveperiode**, når det ikke længere er.

### Gem ændringen

Klik på **Gem ændringer**. En betalt plan faktureres fra det øjeblik, du skifter til den, og hver person, du inviterer på den, faktureres, når du inviterer personen.
:::

API-nøgler virker kun på Growth-planen eller en højere plan, og under Scale-planen fjerner SCIM-forbindelser kun folk. En plan, der stopper dem, siger hvor mange, før du vælger den, og siden **Fakturering** viser **Ikke inkluderet i dette abonnement**, så længe de er stoppet. Intet slettes: de virker igen på en plan, der omfatter dem.

Tilsidesættelser af opbevaring, der stadig er angivet, bliver ved med at gælde under Scale-planen, og telemetri faktureres for de dage, de angiver. Du kan [fjerne dem](/docs/telemetry/data-retention#når-abonnementet-eller-licensen-ikke-længere-omfatter-tilsidesættelser) på alle planer.

> [!NOTE]
> Har du købt OneUptime via en forhandler eller en cloud-markedsplads (AWS Marketplace, Microsoft Marketplace, Google Cloud Marketplace eller Vercel Marketplace)? Siden **Fakturering** siger det. En forhandler skifter din plan for dig, og en markedsplads fakturerer projektets plan og forbrug på din cloud-regning.

## Betalingsmetoder

Kortet **Betalingsmetoder** viser projektets kort. Fakturaer trækkes automatisk på standardkortet.

:::steps
### Klik på Tilføj betalingsmetode

Klik på **Tilføj betalingsmetode** på kortet **Betalingsmetoder**.

### Indtast kortet

Indtast betalingsoplysningerne, og klik på **Save payment method**. Den metode, du tilføjer, bliver standard, og når du tilføjer en, slås betaling efter forbrug til. Det ændrer ikke din plan.
:::

- **Indstil som standard** gør en anden metode på listen til den, fakturaer og abonnementsfornyelser trækkes fra.
- Projektet beholder mindst én betalingsmetode: tilføj en anden, før du sletter den sidste.

## Faktureringsadresse og faktura-e-mail

Kortet **Virksomhedsoplysninger / faktureringsadresse** rummer det, dine fakturaer siger om dig. Klik på **Opdater**, og udfyld to trin:

| Trin | Felter |
| --- | --- |
| **Faktureringsadresse** | **Virksomhedsoplysninger / faktureringsadresse**: virksomhedens juridiske navn, adresse og moms- eller skatte-ID. **Land**: dit faktureringsland. |
| **Fakturaer** | **E-mail til økonomi/regnskab**: hvor fakturaer, kvitteringer og faktureringsbeskeder sendes hen, flere adresser adskilt af kommaer. **Send fakturaer via e-mail**: send hver faktura dertil, så snart den udstedes, og fakturaen for en opfyldning, når den er betalt. |

## Fakturaer

**Projektindstillinger → Fakturering og fakturaer → Fakturaer** viser projektets fakturaer, hver med **Fakturanummer**, **Fakturadato**, **Beløb** og **Fakturastatus**.

- **Betal faktura** betaler en faktura, der stadig er ubetalt.
- **Download** åbner fakturaen som PDF. På en faktura, der stadig er ubetalt, ligger den i rækkens menu **⋯**.

Når din bank stadig behandler en betaling, siger OneUptime det: nogle banker er op til 2 dage om at bekræfte en kortbetaling, og fakturaen opdaterer sig selv. Betal den ikke igen.

## Brugshistorik

**Projektindstillinger → Telemetri og APM → Forbrug** viser, hvor meget telemetri projektet har sendt, pr. dag, signal og ressource: se [Telemetriforbrug](/docs/telemetry/usage). På OneUptime Cloud viser dens liste **Telemetri-forbrugshistorik** også, hvad hver dag kostede, én række pr. produkt, tjeneste og dag:

| Kolonne | Hvad den viser |
| --- | --- |
| **Produkt** | Logs, traces, metrikker og de andre slags telemetri. |
| **Dag** | Den dag, den blev sendt. |
| **Tjeneste** | Tjenesten, eller værten, klyngen eller den anden ressource, der sendte den. |
| **Indtaget data (i GB)** | Hvor meget der kom ind. |
| **Dataopbevaring (i dage)** | Hvor længe den opbevares: gennemsnittet, når noget af den opbevares længere end resten. Hver post faktureres for de dage, den opbevares. |
| **Samlede omkostninger** | Hvad den kostede, i amerikanske dollar. |

En dags forbrug vises, når dagen er slut, senest omkring kl. 08:00 UTC dagen efter. Filtrér efter **Produkt**, **Dag** eller **Tjeneste** for at finde det, der er vokset.

For at sende mindre smider et [drop-filter](/docs/telemetry/drop-filters-and-scrub-rules) de logs og spans, du aldrig læser, væk, før de bliver gemt, og det, det kasserer, faktureres ikke. Før du gemmer et, siger dets formular, hvor meget af det seneste døgns telemetri det matcher, og hvad det ville tage fra de monitorer, dashboards, SLO'er og Sikkerhedsbegivenheder, der læser de samme poster: se [Hvad et filter ville tage](/docs/telemetry/drop-filters-and-scrub-rules#hvad-et-filter-ville-tage).

## Forudbetalte saldi

SMS, opkald, WhatsApp- og Telegram-beskeder betales fra projektets saldo, og OneUptime AI fra dets AI-kreditter. Du fylder hver af dem op på forhånd:

| Saldo | Hvor |
| --- | --- |
| SMS, opkald, WhatsApp og Telegram | **Projektindstillinger → Notifikationer → Notifikationskanaler** |
| OneUptime AI | **Projektindstillinger → AI → AI-kreditter** |

:::steps
### Tilføj til den nu

Klik på **Tilføj til saldo** på sidens kort **Aktuel saldo**. Indtast et beløb fra $20 til $1,000, og klik på **Tilføj til saldo**. Beløbet trækkes på projektets kort.

### Eller lad den genopfylde sig selv

Klik på **Rediger Automatisk genopfyldning** på kortet **Automatisk genopfyldning**, og slå **Aktivér automatisk genopfyldning** til. Den er slået fra fra start. Når den er slået til, lægger OneUptime $20 til, hver gang saldoen falder til $10, eller de beløb, du vælger.
:::

Når en saldo ikke kan betale, sendes beskeden ikke, eller OneUptime AI stopper, og Projektejere får en e-mail. Se [Når en tilkaldelse ikke sendes](/docs/on-call/escalation-rules#når-et-tilkald-ikke-sendes) og [Når AI-kreditterne slipper op](/docs/ai/ai-sre#når-ai-kreditterne-slipper-op).

## Hvem må hvad

| For at | Kræver det |
| --- | --- |
| Læse faktureringssiderne: planen, fakturaer, forbrug, saldi og betalingsmetoder | Projektejer, **Manage Billing**, **Faktureringsadministrator**, **Faktureringsmedlem** eller **Faktureringsseer** |
| Downloade en faktura | Projektejer, Projektadministrator, **Manage Billing**, **Read Invoices**, **Faktureringsadministrator** eller **Faktureringsmedlem** |
| Ændre faktureringsadressen og faktura-e-mailen | Projektejer, **Manage Billing**, **Faktureringsadministrator** eller **Faktureringsmedlem** |
| Slå SMS, opkald, WhatsApp eller Telegram til eller fra | Projektejer, **Manage Billing** eller **Faktureringsadministrator** |
| Tilføje en betalingsmetode | Projektejer, **Manage Billing** eller **Create Payment Method** |
| Betale en faktura | Projektejer, **Manage Billing** eller **Edit Invoices** |
| Skifte plan, tilføje til en saldo eller ændre automatisk genopfyldning | Projektejer eller **Manage Billing** |

En knap, du ikke må bruge, vises låst og siger, hvem der må. Se [Brugere, teams og tilladelser](/docs/permissions/index#teams) for faktureringsrollerne.

## Indstillinger, der kræver en plan

I OneUptime Cloud kræver disse administrationsindstillinger en plan. En side, hvis plan du ikke har, viser, hvad funktionen gør, og hvilken plan den kræver.

| Indstilling | Den plan, den kræver |
| --- | --- |
| Etiketter | Growth |
| API-nøgler | Growth |
| Dine egne SMTP-servere og Twilio-konti | Growth |
| Dine egne LLM-udbydere | Growth |
| Forbinde MCP-klienter | Growth |
| Oprette teams | Scale |
| SSO, OIDC og SCIM | Scale |
| Tilsidesættelser af opbevaring | Scale |
| Auditlogs | Enterprise |

[Sessionsafspilning](/docs/telemetry/session-replay) og [Produktanalyse](/docs/rum/product-analytics) kræver også Growth-planen.

## Opsig planen

For at holde op med at betale for pladser flytter du projektet til gratisplanen. Klik på **Skift til gratisplanen** på kortet **Opsig plan**: OneUptime fortæller, hvad gratisplanen stopper, og flytter projektet, når du klikker på **Skift til gratisplanen** igen. Det kræver en Projektejer eller **Manage Billing** og en betalingsmetode, som enhver planændring gør.

- **Intet slettes.** Dine monitorer, hændelser, statussider og deres historik bliver. Funktioner, som gratisplanen ikke omfatter, holder op med at virke og virker igen, når du skifter tilbage til en plan, der omfatter dem.
- **Forbrug faktureres stadig.** Betaling efter forbrug fortsætter på gratisplanen: den telemetri, dine tjenester sender, og hver monitor, der ikke er en manuel monitor. Stop med at sende telemetri, og slet de monitorer, du ikke længere har brug for, for også at stoppe de gebyrer.
- **Spørgsmål til din regning?** Klik på **Kontakt support** på samme kort for at skrive til support@oneuptime.com.

Når du sletter projektet, stopper al fakturering, og alt i det fjernes for altid, telemetrien inden for et døgn: se [Slet projektet](/docs/configuration/project-settings#slet-projektet). Et projekt købt via en forhandler opsiges hos forhandleren, og et købt via en cloud-markedsplads på markedspladsen.

## Fejlfinding

:::details "Add a payment method in Project Settings > Billing and Invoices > Billing before using paid monitoring or telemetry"
Et projekt på Free-planen skal have en betalingsmetode, før det opretter aktive monitorer eller sender telemetri, fordi de betales efter forbrug. Tilføj en under [Betalingsmetoder](#betalingsmetoder). Manuelle monitorer forbliver gratis.
:::

:::details Et rødt banner siger, at der er ubetalte fakturaer
Et projekt med ubetalte fakturaer bliver inaktivt og slettes, hvis de forbliver ubetalte. Åbn **Fakturaer**, og klik på **Betal faktura** på hver, der stadig er ubetalt.
:::

:::details Et rødt banner siger, at købet på en markedsplads er ophørt
Købet på AWS Marketplace, Microsoft Marketplace eller Google Cloud Marketplace, der betalte for projektet, er blevet opsagt. Projektet er inaktivt: intet i det overvåges, og alt i det bevares. En Projektejer eller en person med **Manage Billing** kan fortsætte med det på to måder. Det virker igen med det samme, og det, projektet har brugt før, faktureres ikke igen.

- **Betal med kort.** Tilføj en betalingsmetode på siden **Fakturering**, klik på **Betal med kort** på kortet **Aktuel plan**, vælg en plan, og klik på **Gem ændringer**. Planen faktureres på kortet fra da af.
- **Køb OneUptime igen** på en af disse markedspladser, og vælg dette projekt, når du sætter købet op.
:::

:::details Skift plan åbner Add a Payment Method
Projektet har endnu ingen betalingsmetode. Tilføj en, og skift så plan.
:::

:::details Telemetri-forbrugshistorik er tom
Forbrug tælles pr. dag, og en dag vises, når den er slut, senest omkring kl. 08:00 UTC dagen efter. Et projekt, der ikke har sendt telemetri, har ingen rækker.
:::

## Næste skridt

:::cards
- [Projektindstillinger](/docs/configuration/project-settings): Alt andet, der gælder for hele projektet.
- [Inviter personer](/docs/permissions/inviting-people): Tilføj de folk, dine pladser er til.
- [Dataopbevaring](/docs/telemetry/data-retention): Opbevar telemetri så længe som nødvendigt, og ikke længere.
- [Drop-filtre og scrub-regler](/docs/telemetry/drop-filters-and-scrub-rules): Hold op med at betale for telemetri, du ikke bruger.
:::
