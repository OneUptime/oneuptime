# Datalagring

OneUptime sparar dina loggar, spår, mätvärden och profiler i ett antal dagar och tar sedan bort dem: 15 dagar, om du inte ändrar det. Den här sidan visar hur det antalet räknas fram, hur du ändrar det för hela projektet och hur du sparar en del telemetri längre eller kortare än resten.

:::cards
- [Hur länge telemetri sparas](#hur-länge-telemetri-sparas): Ordningen som OneUptime läser inställningarna i.
- [Ändra projektets lagring](#ändra-projektets-lagring): Ett enda tal för all din telemetri.
- [Spara en del telemetri längre eller kortare](#spara-en-del-telemetri-längre-eller-kortare): Efter typ, allvarlighetsgrad, status eller tjänst.
- [Vad lagring kostar](#vad-lagring-kostar): Fakturering på OneUptime Cloud, disk när du kör själv.
:::

## Hur länge telemetri sparas

Varje loggpost, span, mätpunkt och profilprov får sin lagringstid när den kommer in. OneUptime räknar ut hur många dagar den ska sparas, stämplar datumet då den går ut och tar bort den efter det datumet. Den mest specifika inställningen vinner:

```mermaid title="Vilken inställning avgör hur länge en post sparas"
flowchart TB
    arrive["En loggpost, ett span<br/>eller en mätpunkt<br/>kommer in"] --> resource{"Angiven på dess<br/>tjänst eller resurs?"}
    resource -->|"Nej"| byType{"Angiven på projektet<br/>för den här typen?"}
    byType -->|"Nej"| projectDefault["Projektets standard:<br/>15 dagar om den<br/>inte ändras"]
    resource -->|"Ja"| stamped["Stämplad med utgång:<br/>ankomst plus<br/>dagarna"]
    byType -->|"Ja"| stamped
    projectDefault --> stamped
    stamped --> deleted["Raderad efter<br/>det datumet"]
```

I sin helhet läser OneUptime de här inställningarna i den här ordningen, och den första som är angiven avgör:

| Ordning | Inställning | Var den anges |
| --- | --- | --- |
| 1 | Dagar för en loggallvarlighetsgrad eller span-status, för en tjänst eller resurs | **Lagring efter telemetrityp**, under **Fler inställningar** på dess sida **Inställningar** |
| 2 | Dagar för en typ av telemetri, för en tjänst eller resurs | Samma kort |
| 3 | Dagar för allt från en tjänst eller resurs | **Datalagring för telemetri**, under **Fler inställningar** på samma sida |
| 4 | Dagar för en loggallvarlighetsgrad eller span-status, för projektet | **Lagring efter telemetrityp**, under **Fler inställningar** på **Datalagring** |
| 5 | Dagar för en typ av telemetri, för projektet | Samma kort |
| 6 | Dagar för allt annat | **Standardlagring (dagar)**, på **Datalagring** |

- **Inställning 1 till 5 är åsidosättningar av lagringen.** De ingår i [Enterprise Edition](/docs/self-hosted/enterprise), och i Scale-planen på OneUptime Cloud. Utan dem sparas varje post enligt projektets standard.
- **En ändring gäller för ny telemetri.** En post behåller datumet den stämplades med: en kortare lagring tar inte bort den tidigare, och en längre sparar den inte längre. Nya poster följer en ändring inom ungefär fem minuter.
- **Undantag följer det de hittades i.** Ett undantag sparas lika länge som det span eller den loggpost det kom från. Session Replays har en egen lagring: se [Andra data med egen lagring](#andra-data-med-egen-lagring).
- **Säkerhetshändelser lagras på samma sätt.** Detektionsregler, Kör på tidigare händelser och hunts läser bara så långt tillbaka som säkerhetshändelser lagras, och säger det där de skulle behöva mer: se [Säkerhetshändelser](/docs/telemetry/security-events).
- **Serveromfattande maximal lagringstid.** På en egenhostad installation kan instansadministratören ange **Maximal telemetrilagring (dagar)** och **Standard telemetrilagring (dagar)** i Admin Dashboard (med valfria undantag per projekt). Nya poster överstiger aldrig gällande maxgräns, medan sparade inställningar lämnas orörda.
- **Högst tio år.** Ingen inställning sparar telemetri längre än 3 650 dagar: OneUptime avvisar ett större tal och räknar ett som sparats tidigare som 3 650.

## Innan du börjar

- **En roll som ändrar projektet.** Projektägare eller Projektadministratör ändrar projektets lagring. En tjänsts eller resurs lagring kräver den roll som ändrar dess andra inställningar.
- **För åsidosättningar, Enterprise Edition eller Scale-planen.** En installation i egen drift behöver en Enterprise-licens, och ett OneUptime Cloud-projekt Scale-planen eller högre. Projektets standardlagring finns i alla utgåvor och planer.

## Ändra projektets lagring

:::steps
### Öppna datalagring

Gå till **Projektinställningar → Telemetri och APM → Datalagring**. **Telemetri och APM** är först hopfälld i sidomenyn: klicka på den för att öppna den. Kortet **Datalagring för telemetri** visar **Standardlagring (dagar)**.

### Ange antalet dagar

Klicka på **Redigera lagringsinställningar**, ange antalet dagar, minst 1, och klicka på **Spara ändringar**.
:::

Det nya talet gäller för varje post som kommer in från och med då och som inte har en egen åsidosättning.

## Spara en del telemetri längre eller kortare

Åsidosättningar sparar det du behöver längre och resten kortare: felloggar i ett kvartal, till exempel, och felsökningsloggar i några dagar.

### För hela projektet

Under standarden, hopfällt under **Fler inställningar**, anger kortet **Lagring efter telemetrityp** dagar för varje typ av telemetri. Klicka på **Redigera åsidosättningar**, fyll i de fält du behöver och lämna resten tomma:

| Typ | Fält |
| --- | --- |
| Loggar | **Standard för loggar (dagar)**, och ett fält för varje loggallvarlighetsgrad |
| Spår | **Standard för traces (dagar)**, och ett fält för varje span-status: Fel, Ok och Ej angiven |
| Mätvärden | **Standard för mätvärden (dagar)** |
| Profiler | **Standard för profiler (dagar)** |

Ett fält som lämnas tomt faller tillbaka på nästa inställning i ordningen ovan, så en allvarlighetsgrad utan egna dagar sparar sina loggar enligt standarden för loggar.

### För en tjänst eller resurs

Öppna tjänstens eller resursens sida **Inställningar** och sedan **Fler inställningar**. Dess kort **Datalagring för telemetri** innehåller **Behåll telemetridata i (dagar)**, ett enda tal för allt den skickar, och dess kort **Lagring efter telemetrityp** har samma fält som projektets. Lämna ett fält tomt för att använda projektets inställningar.

Tjänster, värdar, Kubernetes-kluster, Docker- och Podman-värdar, Docker Swarm-, Proxmox- och Ceph-kluster, lagringssystem, vCenter, databaser, serverlösa funktioner, molnmiljöer, RUM-applikationer och IoT-flottor har alla de här korten. Se [Tjänster](/docs/telemetry/services#ändra-en-tjänst) för en tjänsts sida **Inställningar**.

### När planen eller licensen inte längre omfattar åsidosättningar

- **På en installation i egen drift** slutar åsidosättningar att gälla när Enterprise-provperioden eller respitperioden tar slut utan licens. Ny telemetri sparas enligt projektets standard, korten blir skrivskyddade, och inget av det du har angett tas bort: aktivera en licens så gäller de igen. Se [Enterprise Edition](/docs/self-hosted/enterprise#när-en-licens-löper-ut-eller-saknas).
- **På OneUptime Cloud** fortsätter en åsidosättning som en provperiod eller en högre plan lämnade kvar att gälla under Scale-planen, och telemetri faktureras för de dagar den anger. Du kan ta bort den på alla planer: klicka på **Ta bort åsidosättning** under uppgraderingskortet. Den för projektet finns under **Fler inställningar** på **Datalagring**, och den för en tjänst eller resurs under **Fler inställningar** på dess sida **Inställningar**. Via API:et sätter du `telemetryRetentionConfig` till `null`, och för en tjänst eller resurs även `retainTelemetryDataForDays`. Att ange en åsidosättning igen, även med färre dagar, kräver Scale-planen.

## Andra data med egen lagring

| Data | Sparas i | Var du ändrar det |
| --- | --- | --- |
| Session Replays | 7 dagar om det inte ändras | RUM-applikationens replay-policy: se [Hantera applikationer](/docs/rum/applications#lagring-av-sessionsuppspelningar). |
| Övervakningsloggar, en rad per kontroll | 1 dag om det inte ändras | På en installation i egen drift, **Lagringstid för övervakningsloggar (dagar)** i Admin Dashboard |
| Övervakningsmätvärden, och de mätvärden som SLO:er registrerar | 30 dagar om det inte ändras | På en installation i egen drift, **Lagringstid för övervakningsmätvärden (dagar)** i Admin Dashboard |
| [Telemetrianvändning](/docs/telemetry/usage), en summa per resurs, signal och dag | 120 dagar om det inte ändras | På en installation i egen drift, **Lagringstid för telemetrianvändning (dagar)** i Admin Dashboard |
| Lösta incidenter och larm, med sina tidslinjer, anteckningar och filer | Tills projektet väljer en tid | **Incidenter → Inställningar → Datalagring** och **Larm → Inställningar → Datalagring**: se [Datalagring](/docs/incidents/settings#datalagring). På en installation i egen drift håller **Behåll i högst** i Admin Dashboard alla projekt inom en gräns |
| Aviseringsloggar: e-post, SMS, samtal, push-aviseringar, webhooks samt WhatsApp-, Telegram- och arbetsytemeddelanden | 30 dagar om det inte ändras; 3 dagar på OneUptime Cloud | På en installation i egen drift, **Aviseringsloggar** i Admin Dashboard |
| Körningsloggar: arbetsflödeskörningar, körningar av jourpolicyer och de larm de skickade, datapipelinekörningar och AI-loggar | 90 dagar om det inte ändras; på OneUptime Cloud 30 dagar, och 90 för datapipelinekörningar | På en installation i egen drift, **Körningsloggar** i Admin Dashboard |
| Kontrollen bakom varje incident, larm och statusändring för en monitor, som **Visa loggar** visar den | I sin helhet i 90 dagar om det inte ändras, 90 dagar på OneUptime Cloud; därefter bara dess sammanfattning: statuskod, svarstid och de kriterier den uppfyllde | På en installation i egen drift, **Fullständiga kontroller** i Admin Dashboard |
| OneUptime AI:s koduppgifter, utredningar av incidenter och larm och chattar, med varje steg AI tog | 90 dagar om det inte ändras, 90 dagar på OneUptime Cloud, räknat från det senaste meddelandet i en uppgift eller chatt; det som fortfarande pågår behålls, och det gör även en uppgift vars pull-förfrågan är öppen eller vars sammanfogade korrigering fortfarande kontrolleras i produktion | På en installation i egen drift, **Uppgifter, utredningar och chattar** i Admin Dashboard |
| Varje monitors statusändringar, med kontrollen bakom varje, och dess feed | Alla om det inte ändras; på OneUptime Cloud feedobjekt i 3 år | På en installation i egen drift, **Statusbyten** i Admin Dashboard |

### Statushistorik för monitorer

Drifttid, statussidor och SLO:er beräknas utifrån varje monitors statusändringar, så alla sparas tills en administratör väljer en längd under **Statushistorik för monitorer** i Admin Dashboard: 400 dagar, eller 2, 3 eller 5 år. Därefter, varje dag:

- Varje statusändring som slutade längre tillbaka än så raderas tillsammans med kontrollen bakom den, och likaså varje äldre objekt i en monitors feed.
- En monitors aktuella status, och varje ändring som täcker en del av de senaste 90 dagarna, finns alltid kvar, så att statussidor, monitoröversikter och monitorgrupper aldrig förlorar en dag de visar.
- Varje längd är längre än de 366 dagar som en SLO kan se tillbaka, så en SLO mäter samma sak.
- Drifttid över ett intervall som börjar före den äldsta sparade ändringen räknar bara den tid som de sparade ändringarna täcker, och en monitors statustidslinje börjar vid den ändringen.

## Vad lagring kostar

- **På OneUptime Cloud** faktureras telemetri per intagen GB, och priset per GB inkluderar 15 dagars lagring. Längre lagring kostar proportionellt mer: 30 dagar kostar dubbelt så mycket per GB som 15. Kortare lagring kostar proportionellt mindre, men lagring kortare än 7 dagar faktureras som 7 dagar. Varje post faktureras för de dagar den sparas: en typ av telemetri, en loggallvarlighetsgrad, en span-status eller en tjänst som du sparar längre kostar mer än resten, och det du sparar kortare kostar mindre. Ett undantag kostar inte mer när det sparas längre tillsammans med loggposten eller spanet det kom från. En åsidosättning som en provperiod eller en högre plan lämnade kvar räknas också, tills du [tar bort den](#när-planen-eller-licensen-inte-längre-omfattar-åsidosättningar). **Projektinställningar → Telemetri och APM → Användning** visar dag för dag hur mycket varje tjänst skickade och hur länge det sparas.
- **När du kör själv** finns telemetrin i ClickHouse, och lagringen multiplicerar dess diskutrymme. Se [Dimensionering](/docs/installation/sizing#lagringstid-och-hur-den-påverkar-lagringen).

Telemetri som du inte behöver kostar ingenting om den aldrig lagras: [Drop-filter och scrub-regler](/docs/telemetry/drop-filters-and-scrub-rules) kasserar den när den kommer in.

## Felsökning

:::details Jag sänkte lagringen, men gamla data finns kvar
En post behåller det utgångsdatum som den stämplades med när den kom in. Poster som lagrades före ändringen tas bort på sina egna datum, och bara nya poster följer den nya lagringen.
:::

:::details Åsidosättningskorten visar en uppmaning att uppgradera
Åsidosättningar av lagringen kräver Enterprise Edition på en installation i egen drift, och Scale-planen på OneUptime Cloud. Till dess sparas allt enligt projektets standard.
:::

:::details Diskutrymmet kommer tillbaka en dag efter att data har gått ut
Utgångna poster slutar synas i sökningar, grafer och listor så snart de går ut. På disken tas loggar, mätvärden, spår, undantag och profiler bort vid första midnatt efter det, så deras utrymme kommer tillbaka upp till en dag senare.
:::

## Nästa steg

:::cards
- [Intagningsnycklar](/docs/telemetry/ingestion-keys): Skicka telemetri till ditt projekt.
- [Drop-filter och scrub-regler](/docs/telemetry/drop-filters-and-scrub-rules): Behåll bara den telemetri du behöver.
- [Tjänster](/docs/telemetry/services): Ange en tjänsts egen lagring.
- [Enterprise Edition](/docs/self-hosted/enterprise): Vad åsidosättningar av lagringen följer med.
:::
