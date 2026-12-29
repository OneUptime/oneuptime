# Incidentstatusar och allvarlighetsgrader

Varje incident har två klassificeringar: ett **tillstånd** som säger var den befinner sig i din insats, och en **allvarlighetsgrad** som säger hur ont den gör. Den här sidan förklarar vad varje tillstånd gör, hur du lägger till egna och hur allvarlighetsgrader rangordnas — för alla som konfigurerar incidenter, eller som vill veta varför en incident larmade eller inte, löstes eller inte, eller visades på en statussida eller inte.

:::cards
- [Lägg till egna tillstånd](#lägg-till-egna-tillstånd): Forma din insats och se vad varje tillstånd räknas som.
- [Vad bekräftelse gör](#vad-bekräftelse-gör): Larmningen stoppas och SLA:n markeras som besvarad.
- [Vad lösning gör](#vad-lösning-gör): Monitorerna släpps och SLA:n stängs.
- [Meddela prenumeranterna](#meddela-statussidans-prenumeranter-om-en-tillståndsändring): Spärrarna som en tillståndsändring passerar innan en statussida får höra om den.
:::

## Så fungerar det

I instrumentpanelen liknar tillstånd och allvarlighetsgrader varandra — båda visas som färgade märken i listan över incidenter och som en färgad prick före namnet överallt där du väljer en, och båda är listor i projektet som du kan byta namn och färg på. De gör väldigt olika jobb.

Tillstånd styr beteendet. Tre booleska flaggor på tillståndens rader avgör, tillsammans med tillståndens ordning, vilka incidenter som räknas som aktiva, vilka knappar som visas i incidentens rubrik, när SLA-klockan stannar och när incidenten försvinner från din statussida. Allvarlighetsgrader styr ingenting själva — de är etiketter som beskriver påverkan, och som andra regler kan matcha mot.

```mermaid title="Incidenter rör sig bara nedåt i listan; var ett tillstånd står avgör vad det räknas som"
flowchart TB
    subgraph open["Räknas som inte bekräftad"]
        identified["Identified"]
    end
    subgraph working["Räknas som bekräftad"]
        acknowledged["Bekräftad"]
        mitigated["Mitigated (eget)"]
    end
    subgraph done["Räknas som löst"]
        resolved["Löst"]
        closed["Closed (eget)"]
    end
    identified --> acknowledged
    acknowledged --> mitigated
    mitigated --> resolved
    resolved --> closed
    identified -. "hoppa över" .-> resolved
```

Modellen `IncidentState` har `name`, `description`, `color` och `order`, plus tre booleans: `isCreatedState`, `isAcknowledgedState` och `isResolvedState`. Allt som produkten gör med tillstånd utgår från de booleans och från `order` — aldrig från tillståndets namn. Därför kan du byta namn på **Löst** till "Closed" utan att något går sönder: flaggan följer med raden.

Modellen `IncidentSeverity` har `name`, `description`, `color` och `order` och inget annat. Det finns inga flaggor. Inget i OneUptime behandlar av sig självt **Kritisk incident** annorlunda än **Mindre incident** — allvarlighetsgraden spelar bara roll där du riktar något mot den, som matchningskriteriet **Allvarlighetsgrader för incidenter** i en jourregel.

Några snabba regler:

- **Välj allvarlighetsgrad för att kommunicera påverkan** — den visas i listan över incidenter och på incidentens **Översikt**, och den är ett obligatoriskt fält när du deklarerar en incident.
- **Välj tillstånd för att forma din process** — stegen i insatsen som du faktiskt går igenom, i den ordning du går igenom dem.
- **Lägg inte in brådska i tillstånd** — ett tillstånd som heter "Critical" larmar ingen. Det gör allvarlighetsgraden tillsammans med en jourregel.

> [!TIP]
> Båda listorna skapas när ditt projekt skapas, och båda redigeras under **Incidenter → Inställningar**. Det avsnittet av sidomenyn för Incidenter är hopfällt som standard, så fäll ut **Inställningar** innan du letar efter dem.

## De förskapade tillstånden

Tre tillstånd skapas med projektet, i den här ordningen. Skapandet är idempotent — ett tillstånd läggs bara till när det inte redan finns ett med det namnet.

| Tillstånd        | `order` | Flagga                | Färg      | Vad det betyder                                    |
| ---------------- | ------- | --------------------- | --------- | -------------------------------------------------- |
| **Identifierad**   | `1`     | `isCreatedState`      | `#fd625e` | Tillståndet som nya incidenter hamnar i.           |
| **Bekräftad**    | `2`     | `isAcknowledgedState` | `#ffbf53` | Någon har tagit incidenten.                        |
| **Löst**         | `3`     | `isResolvedState`     | `#2ab57d` | Incidenten är över och slutar räknas som aktiv.    |

> [!NOTE]
> Det första tillståndet heter **Identifierad**, även om flera beskrivningar i produkten fortfarande kallar det "created"-tillståndet. När ett dokument eller en verktygstips säger "skapandetillstånd" menas tillståndet som har `isCreatedState` — i ett nytt projekt är det **Identifierad**.

## Vad varje tillståndsflagga faktiskt gör

| Flagga                | Syfte                                                                                                                                                                                                |
| --------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `isCreatedState`      | Tillståndet som en incident får när ingen har valt något — utom när projektet låter incidenter som deklareras för hand börja som bekräftade och ingen jourpolicy larmar för en sådan incident: se [Incidenter som deklareras för hand](#incidenter-som-deklareras-för-hand). Har inget tillstånd i projektet den här flaggan misslyckas skapandet av en incident med ett fel som ber dig lägga till ett skapandetillstånd för incidenter från inställningarna. |
| `isAcknowledgedState` | Markerar projektets bekräftade tillstånd: det som **Bekräfta** flyttar en incident till och som nyckeltalsrutan för bekräftelse är uppkallad efter. En incident i det, i ett senare tillstånd, eller löst, är bekräftad — **Bekräfta** erbjuds inte längre för den, jouren slutar larma för den, och dess SLA markeras som besvarad. |
| `isResolvedState`     | Markerar projektets lösta tillstånd: det som **Lös** flyttar en incident till och som nyckeltalsrutan för lösning visar. En incident i det, eller i ett senare tillstånd, är löst — den försvinner från **Aktiva incidenter** och från den aktiva delen av en statussida, och dess SLA markeras som löst. |

Ett projekt har ett tillstånd med varje flagga. De tre tillstånden med flaggor har märket **Inbyggd** på inställningssidan; håll muspekaren över det (eller tabba till det) för att läsa vad OneUptime gör med tillståndet. De kan byta namn och färg och dras, men:

- **De behåller sin ordning.** Skapandetillståndet kommer före det bekräftade, och det bekräftade före det lösta. En dragning som skulle bryta det — **Löst** ovanför **Bekräftad** till exempel — avvisas, raderna går tillbaka, och sidan säger varför.
- **De kan inte tas bort.** Deras **Ta bort** finns kvar i radens meny, låst, med orsaken. En massborttagning hoppar över dem och nämner dem som inte borttagna. API:t vägrar också att ta bort ett projekts sista skapande-, bekräftade eller lösta tillstånd.
- **De behåller sin flagga, och inget annat tillstånd får den.** En ändring som skickas genom API:t, Terraform eller ett arbetsflöde och som skulle ta bort flaggan, eller även ge den till ett annat tillstånd, avvisas med orsaken: byt i stället namn på tillståndet med flaggan. I ett projekt som sedan tidigare har två tillstånd med samma flagga gäller det första i ordningen. Båda kan fortfarande byta namn och färg och flyttas, och flaggan kan tas bort från ett av dem.

Eftersom gränssnittet läser tillståndsnamn dynamiskt ändrar ett namnbyte det du ser överallt — nyckeltalsrutorna (**Bekräftad efter** och **Löst efter** med de förskapade namnen), bekräftelsen **Markera incident som …** för ett eget tillstånd och märket i listan över incidenter följer alla namnet som du gav raden.

## Incidenter som deklareras för hand

Varje ny incident börjar i ditt skapandetillstånd och väntar där på att bekräftas. När du deklarerar en själv är det oftast du som tar hand om den: du blir dess Incidentansvarig när du deklarerar den, och att bekräfta den är bara ett klick till. Ett projekt kan i stället låta de incidenterna börja som bekräftade.

:::steps
1. Öppna **Incidenter → Inställningar → Statusar och allvarlighetsgrad → Incidentstatus** (`/dashboard/{projectId}/incidents/settings/state`).
2. Slå på **Starta manuellt rapporterade incidenter som bekräftade** under listan över tillstånd. Det sparas så snart du slår om reglaget.
:::

Reglaget är avslaget i alla projekt tills du slår på det, så en uppgradering ändrar aldrig vem som larmas. Bara Projektägare och Projektadministratörer kan ändra det; för alla andra är reglaget låst och säger vilken behörighet som krävs.

Medan det är påslaget börjar en incident som deklareras för hand — med **Deklarera incident**, var du än öppnar den, eller med incidentformuläret i Slack eller Microsoft Teams — i ditt bekräftade tillstånd när båda de här villkoren gäller:

- **Inget tillstånd är valt för den**, varken av dig eller av mallen som den deklareras från. Ett valt tillstånd går före, som alltid.
- **Ingen jourpolicy larmar för den**, varken en som du har valt eller en från dess mall. Väljer du en policy börjar incidenten i ditt skapandetillstånd, som tidigare, så att policyn larmar sina personer.

När den börjar som bekräftad larmar den ingen: som för varje incident som [deklareras redan bekräftad](/docs/incidents/declaring-incidents#deklarerad-redan-bekräftad-eller-löst) körs ingen jourpolicy, inte ens en som en jourregel lägger till. Dess SLA börjar redan som besvarad, och dess tid till bekräftelse är noll, vilket räknas in i din MTTA.

**Deklarera incident** säger det innan du deklarerar: under **Inledande tillstånd**, under **Jourpolicy** så länge ingen är vald, och på sammanfattningen, som då alltid nämner **Inledande tillstånd**. Formuläret fyller aldrig i **Inledande tillstånd** åt dig: ett tillstånd som väljs där går före, så jourpolicyerna som du väljer i det sista steget skulle inte larma någon. Slack och Microsoft Teams säger det under sina jourpolicyer och i meddelandet om att incidenten har skapats.

Incidenter som ingen deklarerar för hand — som öppnas av monitorer eller incidentregler för larm, via API:t, Terraform, arbetsflöden eller formulär, från ett säkerhetsärende eller av OneUptime AI — börjar i ditt skapandetillstånd, som tidigare. Via API:t är reglaget projektets `startIncidentsDeclaredByHandAcknowledged`.

## Lägg till egna tillstånd

Ett tillstånd som du lägger till är ett steg i din insats som de tre förskapade inte nämner: "Investigating", "Mitigated", "Monitoring", "Closed".

:::steps
### Öppna listan över tillstånd

Gå till **Incidenter → Inställningar → Statusar och allvarlighetsgrad → Incidentstatus**. Kortet **Incidentstatusar** visar dina tillstånd i deras ordning, en rad var: ett grepp att dra det i, dess färg och namn, vad en incident i det **Räknas som**, och dess beskrivning. Meningen under titeln säger det rakt ut: incidenter rör sig bara nedåt i den här listan.

### Skapa tillståndet

Klicka på **Skapa Incidentstatus** i kortets rubrik och fyll i formuläret (fälten nedan). Det nya tillståndet läggs till **precis ovanför det lösta tillståndet** — där de flesta tillstånd hör hemma, och aldrig under det, där det tyst skulle räknas som löst.

### Dra det på plats

Dra en rad i dess grepp för att flytta den. Den nya ordningen sparas när du släpper; det finns inget ordningsnummer att skriva. Med tangentbordet sätter du fokus på greppet, trycker på mellanslag, flyttar med piltangenterna och trycker på mellanslag igen. Kolumnen **Räknas som** uppdateras när du släpper raden.
:::

**Redigera** öppnar samma formulär som skapandet. Tillståndets ID finns under **Visa ID** i radens meny.

| Fält            | Obligatoriskt | Vad det gör                                                                                                                                                                                                                                                    |
| --------------- | ------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| **Namn**        | Ja            | Minst två tecken. Platshållaren föreslår något i stil med "Investigating".                                                                                                                                                                                     |
| **Beskrivning** | Nej           | Fri text som förklarar när en incident står i det här tillståndet.                                                                                                                                                                                             |
| **Färg**        | Ja            | Redan vald när formuläret öppnas: en färg som inget av tillstånden i listan använder än, så att ett nytt tillstånd aldrig får samma röda färg som det ovanför. Välj en annan från raden med namngivna färger (Röd, Orange, Limegrön, Grön, Blågrön, Blå, Indigo, Lila, Magenta, Rosa), eller använd **Anpassad färg** för en exakt varumärkesfärg som `#fd625e`. |
| **Endast för incidenter med dessa etiketter** | Nej | Under **Fler fält**, för ett tillstånd som du har lagt till. Med etiketter erbjuds tillståndet bara på incidenter som har en av dem; tomt erbjuds det på alla incidenter. Se [Begränsa ett tillstånd till vissa incidenter](#begränsa-ett-tillstånd-till-vissa-incidenter). |

Färgen färgar tillståndets märke och pricken före dess namn i varje tillståndsväljare: deklarations- och mallformulären, massåtgärden **Ändra tillstånd**, rubrikens tillståndsmeny och villkoren i regler och filter. Var och en av de väljarna visar tillstånden i den ordning som den här sidan sätter dem i.

Du kan inte sätta de tre flaggorna från det här formuläret — de hör till de förskapade raderna. Ett tillstånd som du lägger till är därför ett tillstånd utan flagga, vilket har tre konsekvenser som är värda att planera för:

- **Var det står avgör vad det räknas som.** Kolumnen **Räknas som** visar det och ändras medan du drar: ovanför det bekräftade tillståndet är en incident i det **Inte bekräftad**; från det bekräftade tillståndet och nedåt räknas den som **Bekräftad**, så jourpolicyerna slutar eskalera den; från det lösta tillståndet och nedåt räknas den som **Löst**, så statussidor slutar visa den som aktiv.
- **Ovanför det lösta tillståndet håller det incidenten aktiv.** **Aktiva incidenter** innehåller incidenterna vars aktuella tillstånd står ovanför det lösta tillståndet, så ett tillstånd som du lägger till där håller incidenten kvar i den aktiva listan och i räknaren i sidofältet. Ett tillstånd som har dragits under det lösta tillståndet räknas som löst överallt — i de aktiva listorna, på statussidor, i påminnelser och för SLA:n — och att flytta en incident in i det från **Löst** är inte en andra lösning.
- **Du flyttar in en incident i det från rubriken.** När en incident är bekräftad är rubrikens huvudknapp nästa tillstånd i din ordning, så ett eget tillstånd ovanför det lösta visas som **Markera som `<state name>`**, med **Lös** bredvid. Pilen på huvudknappen visar varje annat tillstånd efter det aktuella, under **Ändra tillstånd till**. Bekräftelsen heter **Markera incident som `<state name>`**, med en skicka-knapp **Markera som `<state name>`**.

> [!TIP]
> En vanlig form är ett lindringssteg mellan det bekräftade och det lösta tillståndet — skapa "Mitigated", så hamnar det precis ovanför **Löst**, efter **Bekräftad**, och räknas som bekräftat. För ett triagesteg innan någon har bekräftat incidenten drar du det ovanför **Bekräftad**.

> [!NOTE]
> På OneUptime Cloud krävs planen **Growth** eller högre för att lägga till eller ändra incidentstatusar och allvarlighetsgrader. Alla planer kan läsa dem, använda dem och ta bort dem som du har lagt till.

## Begränsa ett tillstånd till vissa incidenter

Vissa steg hör till ett enda slags incident: "Myndigheten underrättad" betyder något för en dataläcka, och ingenting för en långsam sida. Ge ett sådant tillstånd en etikett, så erbjuds det bara på incidenter som har den etiketten.

:::steps
### Sätt etikett på incidenterna

Den som deklarerar incidenten kan välja etiketten, eller så lägger en regel till den: under **Incidenter → Regler → Etikettregler** kan en regel matcha en incident på dess rubrik, dess allvarlighetsgrad, dess monitorer, deras etiketter eller deras **Monitortyp**. Se [Etikett- och ägarregler](/docs/configuration/label-and-owner-rules).

### Ge tillståndet etiketten

Gå till **Incidenter → Inställningar → Statusar och allvarlighetsgrad → Incidentstatus** och redigera tillståndet. Välj under **Fler fält** etiketten i **Endast för incidenter med dessa etiketter**; av flera etiketter behöver en incident bara en. Listan visar nu kolumnen **Erbjuds på** med varje tillstånds etiketter, eller **Alla incidenter** för ett tillstånd utan några.
:::

En incident utan etiketten erbjuds inte längre tillståndet: inte av knapparna och förloppsindikatorn på dess sida, inte av **Ändra tillstånd** i listan, inte på dess tidslinje och inte i Slack, Microsoft Teams, Mattermost eller mobilappen. En massändring lämnar en sådan incident som den är och säger varför. När du deklarerar en incident erbjuder **Inledande tillstånd** tillståndet så snart du har valt etiketten.

- **De inbyggda tillstånden gäller alla incidenter.** Att bekräfta och lösa, för hand eller automatiskt, fungerar från alla tillstånd.
- **En incident stannar i det tillstånd den är i**, även om den förlorar etiketten, och går vidare därifrån.
- **Filter listar fortfarande alla tillstånd**, så att du kan hitta incidenterna i vart och ett av dem.
- **En episod går efter sina egna etiketter**, som en regel på fliken **Episodregler** kan lägga till. Dess incidenter flyttas med den, vilka etiketter de än har.
- **Tar du bort etiketten** försvinner den även från tillståndet. Ett tillstånd som blir utan etiketter erbjuds på alla incidenter igen.
- **Etiketterna avgör vad som erbjuds, inte vad som är tillåtet.** API:et, Terraform och arbetsflöden kan flytta en incident till vilket senare tillstånd som helst. I API:et är etiketterna tillståndets `onlyForLabels`.

## Ordningen är en verklig begränsning, inte en visningspreferens

Ordningen upprätthålls när en tillståndsändring skrivs, inte bara när listan ritas. En och samma regel gäller för varje tillståndsändring av en incident, ett larm, en incident- eller larmepisod och en underhållshändelse, vem som än gör den — instrumentpanelen, Slack, Microsoft Teams, API:t, Terraform, ett arbetsflöde eller OneUptime själv — och oavsett om den skickas som en rad på postens tillståndstidslinje eller som en uppdatering av dess aktuella tillstånd:

- **Övergångar bakåt avvisas.** Att flytta en incident till ett tillstånd som står tidigare i ordningen än dess nuvarande misslyckas med ett fel som nämner båda tillstånden: "Incident cannot transition to Acknowledged state from Resolved state because Acknowledged is before Resolved in the order of incident states." En episod är bunden av samma regel som incidenterna den grupperar, med ett eget felmeddelande ("Episode cannot transition to …"), så en löst episod flyttas inte tillbaka till ett tidigare tillstånd — och inte heller, genom den, dess incidenter. En uppdatering som skulle flytta en post bakåt avvisas innan något sparas.
- **Att välja det aktuella tillståndet igen avvisas.** Att sätta en incident i det tillstånd den redan är i misslyckas med "Incident state cannot be same as previous state."
- **En bakåtdaterad rad måste passa mellan sina grannar.** Att infoga en tidslinjerad avvisas också när raden efter den har samma tillstånd, eller ett som ligger tidigare i ordningen. Ett tillstånd som redan var över när du lägger till det hör bara till historiken: ägare och statussideprenumeranter meddelas inte om det, och flödet och kanalerna säger att det lades till i historiken, och från när till när det gällde.
- **Rubrikens knappar följer de flaggade tillståndens plats i ordningen.** **Bekräfta** och **Lös** erbjuds utifrån var det aktuella tillståndet står i den sorterade listan. Ett eget tillstånd som är placerat *efter* det lösta tillståndet visar aldrig en knapp **Lös**, eftersom en incident i det redan räknas som löst. Rubrikens tillståndsmeny och formuläret för tillståndsändring i Slack och Microsoft Teams erbjuder bara tillstånden efter det aktuella; för en post i listans sista tillstånd säger Slack och Teams "There is no later state to move this incident to." i stället för att öppna ett tomt formulär.

Så när du lägger till ett tillstånd, placera det där en incident verkligen skulle passera det. Att ordna det fel ser inte bara konstigt ut — det gör övergångar omöjliga. Att flytta ett tillstånd längre ner ändrar vad incidenterna som redan är i det räknas som, i samma ögonblick som du släpper det.

En episod flyttar bara sina incidenter dit de kan gå. När en episod byter tillstånd flyttas var och en av dess incidenter med bara om incidentens egen ordning tillåter flytten: En incident som redan är i det tillståndet, eller förbi det — löst på egen hand, eller i ett eget tillstånd efter det lösta tillståndet — stannar där den är. Varje incidents flytt står i incidentens egen tidslinje och flöde. I Slack och Microsoft Teams säger episodens egen tillståndsändring hur många av dess incidenter som flyttades med: ett meddelande, inte ett per incident. En incident med en egen kanal får också veta om flytten där, som när den flyttas ensam. En kanal som dina incidentregler publicerar i och som inte hör om episoden får veta om incidenterna den flyttade en gång, i ett meddelande som nämner dem.

En flytt går uppåt i listan igen: en grupperingsregels återöppning. En regel som är inställd på att öppna nyligen lösta episoder igen öppnar en löst episod igen när en matchande incident kommer inom dess tidsfönster, och flyttar episoden tillbaka till ditt skapandetillstånd. Det är OneUptimes egen flytt — inget du skickar kan be om den — och den öppnar inte episodens incidenter igen.

För att rätta ett tillstånd som satts av misstag tar du bort dess rad på sidan med postens tillståndstidslinje (se [Tillståndstidslinjen](#tillståndstidslinjen)). Posten går tillbaka till tillståndet i dess senaste återstående rad; en episod där du tar bort raden som löste den är öppen igen, och dess lösningstid rensas. Är posten då inte längre bekräftad fortsätter larmningen där den stannade: varje jourpolicy larmar sin nästa nivå, och personer vars regler fortfarande har något att skicka får det.

Via API:t och Terraform är ordningen kolumnen `order`: lägre tal kommer först. Ett tillstånd som skapas utan hamnar precis ovanför det lösta tillståndet. Ett tal du skriver behålls som det skrevs och flyttar inget annat tillstånd, så ett tillstånd som hanteras av Terraform läser tillbaka talet det fick; av två tillstånd med samma tal visas det äldsta först. De inbyggda tillstånden behåller ändå sin ordning: en skrivning som skulle ge två av dem samma tal eller rubba deras ordning nekas.

## De förskapade allvarlighetsgraderna

Tre allvarlighetsgrader skapas med projektet, i den här ordningen, den allvarligaste först:

| Allvarlighetsgrad     | `order` | Färg      | Förskapad beskrivning                                                                                                                                                                     |
| --------------------- | ------- | --------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| **Kritisk incident** | `1`     | `#b70400` | Issues causing very high impact to customers. Immediate response is required. Examples include a full outage, or a data breach.                                                          |
| **Stor incident**    | `2`     | `#fd625e` | Issues causing significant impact. Immediate response is usually required. We might have some workarounds that mitigate the impact on customers. Examples include an important sub-system failing. |
| **Mindre incident**    | `3`     | `#ffbf53` | Issues with low impact, which can usually be handled within working hours. Most customers are unlikely to notice any problems. Examples include a slight drop in application performance. |

Allvarlighetsgraden är obligatorisk när du deklarerar en incident, och den är obligatorisk i varje incidentspecifikation i en monitors kriterier, så varje incident — manuell eller automatisk — kommer med en. Se [Deklarera en incident](/docs/incidents/declaring-incidents) för deklarationsflödet och [Incident- och larmmallar](/docs/monitor/incident-alert-templating) för vägen via monitorer.

## Redigera allvarlighetsgrader

Gå till **Incidenter → Inställningar → Statusar och allvarlighetsgrad → Incidentallvar**. Samma form som tillståndssidan — en rad per allvarlighetsgrad, den allvarligaste först, dra en rad för att ändra dess rang, **Skapa Incidentallvar** lägger till en sist (den minst allvarliga), med **Namn**, **Beskrivning** och **Färg** på formuläret, färgen redan vald som på tillståndsformuläret.

Rangen spelar roll överallt där OneUptime jämför allvarlighetsgrader: en episod tar allvarlighetsgraden från sin allvarligaste incident, och Critical och Warning i en rekommendation för en monitor motsvarar din första och andra allvarlighetsgrad.

Två skillnader mot tillstånd:

- **Ingen är inbyggd.** Vilken allvarlighetsgrad som helst kan tas bort, även de tre förskapade, när ingen incident och ingen episod har den längre: se [Arkivera en status eller allvarlighetsgrad](#arkivera-en-status-eller-allvarlighetsgrad).
- **Det finns inga flaggor att ärva och inget "Räknas som".** En ny allvarlighetsgrad beter sig exakt som de förskapade — den är en etikett med en färg och en rang.

Där allvarlighetsgraden gör mer än att beskriva: under **Incidenter → Regler → Jourregler** är en regels fält **Allvarlighetsgrader för incidenter** ett matchningskriterium. Att ange **Kritisk incident** där är hur "larma databasteamet vid allt kritiskt" uttrycks — jourpolicyn sitter på regeln, inte på allvarlighetsgraden.

**Att ändra en incidents allvarlighetsgrad** — under **Redigera** på incidentens kort **Incidentdetaljer**, via API:t eller Terraform (`incidentSeverityId`), med ett arbetsflöde eller med AI-verktygen — gör samma fyra saker oavsett hur det skickas: incidentens flöde får en post **Incident updated** som nämner den nya allvarlighetsgraden, incidentens SLA-tidsgränser och SLA-status räknas om, dess påminnelseregel matchas igen, och incidentmätvärdena räknar en ändring av allvarlighetsgrad. Att spara den allvarlighetsgrad som incidenten redan har gör ingen av dem, så redigerar du bara titeln på en incident förblir dess SLA-tidsgränser, påminnelser och antal ändringar av allvarlighetsgrad som de var. Ett larms allvarlighetsgrad fungerar på samma sätt för dess flödespost och dess påminnelser.

## Arkivera en status eller allvarlighetsgrad

Arkivera en status eller allvarlighetsgrad som ditt team inte längre ska använda, i stället för att ta bort den. Arkivering ändrar ingen incident. Att ta bort en status tar bort dess rader ur varje incidents historik, och en allvarlighetsgrad kan inte tas bort så länge incidenter har den.

- **Arkivera** finns i radens meny **⋯**. Den frågar först och listar de regler, mallar, mätningar, monitorkriterier och arbetsflöden som är inställda på att använda värdet: De fortsätter att använda det tills du ändrar dem.
- **Personernas egna jourregler finns kvar.** För en allvarlighetsgrad säger dialogen också hur många personer som har jourregler för den. De reglerna förblir som de är, så incidenter med den larmar fortfarande de personerna. På varje persons sida **Så når man mig** kommer den arkiverade allvarlighetsgraden sist, markerad med **Arkiverad**: Dess regler kan ändras eller tas bort, men inga nya kan läggas till.
- **Ingen kan välja den igen.** Rapporteringsformuläret, **Ändra tillstånd**, incidentens sidhuvud, Slack, Microsoft Teams, regler, mallar och monitorkriterier utelämnar den. API:et, Terraform och MCP avvisar den och anger värdet och var den kan avarkiveras.
- **Incidenter behåller den.** En incident som har den behåller den vid varje senare redigering, dess statustidslinje visar den fortfarande, och du kan fortfarande filtrera på den.
- **Arkiverade värden listas för sig**, i det hopfällda avsnittet **Arkiverade incidentstatusar** eller **Arkiverade allvarlighetsgrader för incidenter** under tabellen, med vem som arkiverade varje värde och när. **Avarkivera** återställer ett som det var.
- **Vissa kan inte arkiveras.** Den skapade, den kvitterade och den lösta statusen, och projektets sista allvarlighetsgrad som inte är arkiverad. Deras **Arkivera** är låst, med skälet.

**Ta bort** talar först om vad den skulle göra. Så länge incidenter eller episoder har värdet nekas borttagningen, och dialogen listar dem. Annars listar den vad borttagningen skulle ändra och erbjuder **Arkivera i stället**. Om du vill ta bort flera på en gång markerar du dem och väljer **Ta bort** under **Massåtgärder**: Dialogen säger först samma sak för alla, de som inte kan tas bort förblir som de är, och resten tas bort.

## Flytta en incident genom dess tillstånd

Det finns fem sätt som en incident byter tillstånd på:

| Sätt                | Var                                                                                         | Vad det frågar efter                                                                                                                                                                                         |
| ------------------- | ------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| **Knappar i rubriken** | Incidentens rubrik: **Bekräfta**, **Markera som `<state name>`** och **Lös**, och **Ändra tillstånd till** under pilen på huvudknappen | En kort bekräftelse — **Bekräfta incident** eller **Lös incident** — med **Meddela statussideprenumeranter** och, hopfällt under **Lägg till en offentlig anteckning**, den valfria **Offentlig anteckning** med väljaren **Välj anteckningsmall** (när projektet har anteckningsmallar). En lösning fäller även ihop en valfri rotorsak under **Lägg till rotorsaken**. |
| **Tillståndstidslinje** | **Tillståndstidslinje** i incidentens sidomeny                                          | En rad som läggs till för hand, med **Incidentstatus**, **Börjar den** och **Meddela statussideprenumeranter**.                                                                                             |
| **Rad i listan** | Menyn **⋯** på en incidents rad i listan över incidenter: **Bekräfta**, **Lös** och **Ändra tillstånd** | Bekräftelsen från sidhuvudet, med incidentens namn. En incident som en annan ändring har flyttat under tiden lämnas som den är, och dialogen säger varför. Den frågar inte efter rotorsaken. |
| **Massändring**     | **Bekräfta**, **Lös** eller **Ändra tillstånd** på ett urval i listan över incidenter                                   | En sida med tillståndet, **Meddela statussideprenumeranter** och samma hopfällda **Lägg till en offentlig anteckning**.                                                                                     |
| **Automatiskt**     | Ett monitorkriterium eller din egen kod                                                     | Ett kriterium med **Lös incident automatiskt** påslaget löser sin incident när kriteriet inte längre uppfylls. API:t ändrar tillståndet genom att skapa en rad på `/api/incident-state-timeline`.            |

Står det aktuella tillståndet före det bekräftade tillståndet erbjuder rubriken **Bekräfta** och **Lös**. Efter det är huvudknappen nästa tillstånd i din ordning, med **Lös** bredvid, eller bara **Lös** när inget annat tillstånd kommer först. Bekräftelse stoppar också all eskalering från jouren för incidenten. Den som med sin roll inte får ändra incidentens tillstånd ser knapparna låsta och ingen meny med andra tillstånd: pekar du på en nämner den behörigheterna som skulle tillåta det.

Var och en av dem skriver en tidslinjerad. En tillståndsändring gör också några saker som du inte behöver be om: den skriver en post i incidentens flöde, tilldelar en Incidentansvarig om incidenten inte har någon än, och uppdaterar SLA-klockan. Att öppna en löst incident igen startar en ny SLA-post från tidpunkten då den öppnades igen.

## Vad bekräftelse gör

En incident är bekräftad från det ögonblick den går in i ditt bekräftade tillstånd, i ett senare tillstånd — ett tillstånd **Mitigated** eller **Investigating** som du har placerat under **Bekräftad** — eller i ett löst tillstånd, vilket av de fem sätten ovan som än flyttar den. Kolumnen **Räknas som** på inställningssidan för tillstånd visar vilka tillstånd det är. När den är bekräftad:

- **Bekräfta erbjuds inte längre.** Inte i incidentens rubrik, inte i mobilappen (dess knapp och dess svepning), inte i Slack eller Microsoft Teams och inte via `acknowledge_incident` på OneUptime MCP-servern. Att bekräfta den ändå — från en larmsida, Slack eller Teams — flyttar den inte uppåt i listan igen: svaret säger vem som kom först och när, till exempel "Incident INC-2 was already acknowledged by Simon Lee at 6:07 PM."
- **Jouren slutar larma för den.** En jourhavande som bekräftar sitt larm efter att en kollega har bekräftat incidenten, eller flyttat den vidare, får sitt larm bekräftat, och incidenten stannar där den är.
- **SLA:n markeras som besvarad** vid den första sådana flytten; att gå vidare genom senare tillstånd behåller den tidpunkten.
- **Tiden till bekräftelse löper till den första flytten** — nyckeltalsrutan på incidentens **Översikt**, mätvärdet **Time to Acknowledge**, en mätning som slutar när **Incidenten bekräftas**, och MTTA i sammanfattningarna i Slack och Microsoft Teams. En incident som gick direkt från **Identifierad** till **Investigating** bekräftades då; en som löstes direkt bekräftades när den löstes.
- **Ett filter Bekräftad** — på en instrumentpanels widget med en incidentlista till exempel — visar incidenterna i ditt bekräftade tillstånd och i varje senare tillstånd, fram till löst.
- **Incidentlistan säger vem som bekräftade den**, i kolumnen **Bekräftad av** eller, där listan inte har plats för den, under incidentens tillstånd: den som gjorde den första flytten, från instrumentpanelen, mobilappen, ett larm, Slack eller Microsoft Teams. En API-nyckel, ett arbetsflöde eller OneUptime självt nämns som just det. En incident som löstes innan någon bekräftade den nämner personen som löste den, eller ingen när det inte var en person, och en som är öppen igen nämner ingen. Filtret **Bekräftad av** ovanför listan hittar de incidenter som en person har bekräftat.

Larm och episoder följer samma regel, med dina larmtillstånd.

## Vad lösning gör

En incident är löst när den går från ett tillstånd ovanför ditt lösta tillstånd in i det lösta tillståndet, eller in i ett senare tillstånd — vilket av de fem sätten ovan som än flyttar den. Varje lösning:

- **Släpper monitorerna som incidenten håller.** En incident som deklareras öppen håller sina monitorer: den satte dem i sin status från **Ändra övervakningsstatus till**, när den nämner en, och pausade, när den deklarerades för hand med **Pausa övervakningen** ikryssad, deras övervakning, utom på monitorer som är inställda på att fortsätta övervakas under incidenter. En redigering medan den är öppen — att lägga till monitorer eller ändra den statusen — får den också att hålla dem. Lösningen återupptar deras övervakning och sätter tillbaka dem till drift, om inte en annan öppen incident fortfarande ligger på dem, och från och med då håller incidenten ingenting. En monitor som en annan öppen incident som deklarerats för hand fortfarande pausar förblir pausad; en incident som öppnats igen sedan sin lösning håller ingenting, så den håller ingenting pausat. Så en incident som deklareras redan löst släpper ingenting, och det gör inte heller en andra lösning efter att den öppnats igen: en status som dess monitorer fick under tiden — från sina sonder, från underhåll eller satt för hand — står kvar. Se [Övervakning medan en incident är öppen](/docs/incidents/declaring-incidents#övervakning-medan-en-incident-är-öppen).
- **Markerar SLA:n som löst** och skriver, när OneUptime AI:s utkast till efteranalyser är påslagna, ett utkast till en efteranalys.

Att gå vidare från **Löst** till ett senare tillstånd — **Closed** till exempel — är inte en andra lösning: inget av detta körs igen, och ingen ny SLA startar. En incident som deklarerades innan OneUptime började registrera detta släpper sina monitorer vid sin nästa lösning, som tidigare.

## Ange rotorsaken när du löser

När incidentens rubrik löser den, med **Lös** eller med **Ändra tillstånd till** ett löst tillstånd, fäller bekräftelsen ihop en valfri **Rotorsak** under **Lägg till rotorsaken**: varför den inträffade. Det du skriver där blir incidentens rotorsak, som om du hade skrivit det på dess sida **Rotorsak**, och OneUptime AI:s utredning av incidenten jämförs med det (se [Hur bra OneUptime AI klarar sig](/docs/ai/ai-sre#hur-bra-oneuptime-ai-klarar-sig)). Lämnar du det tomt löses incidenten som tidigare och behåller den rotorsak den har.

Att ange den kräver behörighet att redigera incidenten, utöver behörigheten att ändra dess tillstånd: den som saknar den erbjuds inte **Lägg till rotorsaken**, och en tillståndsändring som den personen skickar med en rotorsak avvisas helt, så incidenten behåller sitt tillstånd. Via API:et skickar du den med raden du skapar på `/api/incident-state-timeline`, som `writtenRootCause` i `miscDataProps`.

## Tillståndstidslinjen

Incidentens sida **Tillståndstidslinje** i incidentens sidomeny är granskningsspåret för varje tillstånd som incidenten har varit i. Kortet på den sidan ritar incidentens hela förlopp som en tidslinje:

- **Bandet** visar varje tillstånd som ett stycke i sin färg, lika långt som incidenten var i det, så att förloppet går att läsa av med en blick. Så länge incidenten är öppen går bandet fram till **Nu**; när den är löst slutar bandet strax efter den senaste ändringen. Peka på ett stycke för att se när det började och hur länge det varade, och klicka på det för att hitta ändringen i listan. Ändringar som ligger för tätt för att skiljas åt ritas som ett randigt stycke: klicka på det, eller dra över bandet, för att zooma in, och **Återställ zoom** går tillbaka.
- **Ovanför bandet** står varje tillstånd med den tid incidenten var i det.
- **Under bandet** står varje ändring, senaste först, grupperad per dag och i din tidszon: när den började och slutade, hur länge den varade, vem som gjorde den och under den **Statussidans prenumeranter:** om statussidans avisering för ändringen skickades, hoppades över eller fortfarande väntar, med en länk **mer information** och — när utskicket misslyckades — en åtgärd **Försök igen**. **Försök igen** skickar bara tillståndsändringen till de prenumeranter som inte har fått den än, om du inte ber om att alla prenumeranter ska få den igen.

Varje ändring har två åtgärder:

- **Visa orsak** — öppnar en dialog **Rotorsak** som visar den Markdown som registrerades med tillståndsändringen.
- **Visa loggar** — öppnar en dialog som förklarar varför statusen ändrades, med en vy **Incidenttillståndslogg**. När ändringen är mer än 90 dagar gammal visar vyn bara sammanfattningen av kontrollen bakom den, om inte en server i egen drift behåller kontroller i sin helhet längre: se [Datalagring](/docs/telemetry/data-retention).

**Tidslinje** och **Tabell** i kortets rubrik växlar mellan tidslinjen och tabellen som sidan var tidigare: en rad per ändring med **Börjar den**, **Slutar den** och **Varaktighet**, filter, sparade vyer och massåtgärder. Ditt val sparas i webbläsaren, för alla statustidslinjer. Larm, episoder och underhållshändelser ritar sina tillståndstidslinjer på samma sätt. En monitors och en nätverksplats **Statustidslinje** öppnas i stället på den senaste månaden, vald som vilket annat tidsintervall som helst, med perioden före och efter ett klick bort.

I instrumentpanelen kan tidslinjerader läggas till och tas bort, men inte redigeras; en incident behåller alltid minst en rad. Via API:t kan en rads `startsAt` rättas, och varje mätning som räknas fram från tidslinjen följer med. Raden före slutar då vid den nya tiden, som måste ligga mellan början på raden före och början på raden efter. En rads tillstånd kan också rättas, till ett som passar mellan tillstånden på raden före och raden efter. Den senaste raden behåller sitt tillstånd, eftersom incidenten är i det: ta bort den raden i stället.

> [!WARNING]
> Att ta bort fel rad skriver om incidentens historik, så använd det som ett verktyg för rättelser och inte som en vana för städning.

## Listan Aktiva incidenter

**Incidenter → Aktiva incidenter** är listan som du håller koll på under ett jourpass. Dess definition är exakt ett villkor: incidentens aktuella tillstånd står ovanför ditt lösta tillstånd — det första tillståndet i ordningen med flaggan `isResolvedState`. Inget annat tas med i beräkningen — inte allvarlighetsgraden, inte åldern, inte om någon har bekräftat den.

Posten i sidomenyn har ett rött märke med en räknare som använder samma fråga, så märket och listan är alltid överens. Finns det inget att se, säger sidan det.

Den praktiska följden: ett eget tillstånd som du lägger till ovanför det lösta tillståndet håller incidenter kvar i den här listan — "Mitigated" är inte "klart" — och ett som du placerar efter det tar ut dem, som det lösta tillståndet gör. Larm och episoder följer samma regel med sina egna tillstånd, och räknarna i sidomenyn, påminnelserna, statussidorna och mobilappen läser alla den.

**Alla projekt**, överst i den här listan när du tillhör mer än ett projekt, öppnar den för alla projekt du tillhör på en gång, med varje incidents projekt bredvid. Aviseringsklockan och **Aktiva incidenter** i kommandopaletten öppnar den också. Varje projekts incidenter följer projektets egna tillstånd, varje incident öppnas i sitt eget projekt, och du ser det du kunde se i det projektet: ingenting från ett projekt där din roll inte får läsa incidenter, eller som kräver enkel inloggning tills du loggar in med den, och en privat incident bara om den ägs av dig eller ett av dina team. **Inte bekräftad** begränsar listan till de incidenter som fortfarande är i sitt projekts skapandetillstånd. **Väntar på dig** och **Väntar på andra** delar upp dem efter vem som ska ta hand om dem, som klockan gör: se [Vad klockan räknar](/docs/introduction/home#vad-klockan-räknar).

## Meddela statussidans prenumeranter om en tillståndsändring

En tillståndsändring kan meddela dina statussidors prenumeranter, men den passerar flera spärrar. Att förstå dem sparar mycket felsökning av typen "varför fick ingen något meddelande".

```mermaid title="Når en tillståndsändring prenumeranterna?"
flowchart TB
    change["Tillståndsändring<br/>sparad"] --> box{"Aviseringsrutan<br/>påslagen?"}
    box -->|Nej| skipped["Hoppades över"]
    box -->|Ja| note{"Offentlig<br/>anteckning med?"}
    note -->|Ja| carried["Anteckningen<br/>är meddelandet"]
    note -->|Nej| queued["Rad köad"]
    queued --> gates{"Genom alla spärrar?"}
    gates -->|Nej| reason["Hoppades över,<br/>orsak registrerad"]
    gates -->|Ja| sent["Prenumeranterna<br/>meddelade"]
```

Avisering begärs per tidslinjerad med **Meddela statussideprenumeranter** (`shouldStatusPageSubscribersBeNotified`), kryssrutan i dialogen för tillståndsändringar och på det manuella tidslinjeformuläret. I dialogen för tillståndsändringar börjar den avstängd när incidenten deklarerades utan att meddela prenumeranterna. Samma kryssruta avgör också om dialogens offentliga anteckning meddelar någon. När den är avstängd sparas raden med statusen överhoppad och en förklaring. När den är påslagen köas raden och ett bakgrundsjobb plockar upp den — jobbet körs varje minut, så leveransen är snabb men inte omedelbar.

**Raden i kön hoppas sedan över när något av detta gäller:**

- **Det nya tillståndet är skapandetillståndet.** Prenumeranterna meddelades redan när incidenten deklarerades, så den första tidslinjeraden skickar medvetet inte ett andra meddelande.
- **Tillståndet var redan över när det lades till.** En bakåtdaterad rad med en senare efter sig rättar bara historiken: incidenten är i ett annat tillstånd.
- **Incidenten har inga monitorer kopplade.** Utan resurser finns ingen statussida att koppla incidenten till.
- **Incidenten är inte synlig på statussidan** (`isVisibleOnStatusPage` är avstängd).
- **Statussidan har stängt av incidenter** (`showIncidentsOnStatusPage` är avstängd). Det här gäller per statussida — andra sidor som visar samma monitor meddelas fortfarande.
- **Statussidan ligger utanför incidentens omfång.** En incident som med **Begränsa till dessa statussidor** är begränsad till vissa statussidor meddelar bara de sidorna bland dem som visar dess monitorer, och en sida med **Visa bara incidenter som är begränsade till den här sidan** påslaget meddelas aldrig om en incident som inte är begränsad till den. Även detta gäller per statussida. Se [En statussida per målgrupp](/docs/status-pages/one-status-page-per-audience).

**En sak till som ändrar utfallet.** Skriver du en **Offentlig anteckning** i dialogen för tillståndsändringar (under **Lägg till en offentlig anteckning**) eller i massåtgärden **Ändra tillstånd** medan **Meddela statussideprenumeranter** är påslaget, markeras tidslinjeraden som redan meddelad i stället för att köas, och dess statusmeddelande säger att anteckningen bar den. Det är själva anteckningen som når prenumeranterna, så de får ett meddelande i stället för två. En anteckning med bara blanksteg publiceras inte, och raden köas som vanligt. Tillståndsändringar för schemalagt underhåll fungerar på samma sätt. Händelsetypen bakom det vanliga meddelandet om en tillståndsändring är `Subscriber Incident State Changed`.

**Anteckningen säger vad incidenten är nu.** Eftersom anteckningen är det enda meddelandet nämner den det nya tillståndet på varje kanal, som meddelandet om tillståndsändringen skulle ha gjort: e-postens ämne lyder `[Resolved Incident] <title>` och dess detaljer visar en rad **Status** i tillståndets färg, sms:et säger `Incident <title> on <status page> is Resolved.`, meddelanden i Slack och Microsoft Teams har en rad `**Status:** Resolved`, och webhookens payload `IncidentNoteCreated` har `incidentState` i `data`. En anteckning som publiceras för sig behåller sitt vanliga meddelande, och det gör även en redigerings uppdateringsavisering.

**Att publicera anteckningen kräver en egen behörighet.** Att ändra tillståndet och att publicera en offentlig anteckning är separata behörigheter (**Create Incident State Timeline** och **Create Incident Status Page Note** i en anpassad roll; de inbyggda incident- och projektrollerna har båda). Att ändra tillståndet kräver ingen behörighet att redigera incidenten: se [Ändra ett tillstånd](/docs/permissions/index#ändra-ett-tillstånd). Den som får ändra en incidents tillstånd men inte publicera offentliga anteckningar erbjuds inte **Lägg till en offentlig anteckning** i dialogen eller i massåtgärden **Ändra tillstånd**. En tillståndsändring som den personen skickar med en anteckning via API:t avvisas i sin helhet, med ett meddelande som säger att tillståndet inte ändrades och varför, så att en ändring aldrig registreras som meddelad av en anteckning som aldrig publicerades. Utelämna anteckningen, så går ändringen igenom. Larm, larmepisoder och incidentepisoder erbjuder i stället en privat anteckning med en tillståndsändring (**Lägg till en privat anteckning**), och den fungerar på samma sätt: att publicera den kräver anteckningens egen behörighet (**Create Alert Internal Note**, **Create Alert Episode Internal Note** eller **Create Incident Episode Internal Note** i en anpassad roll; de inbyggda larm-, incident- och projektrollerna har dem), och en tillståndsändring som skickas med en privat anteckning av någon utan den behörigheten avvisas i sin helhet, så att tillståndet inte ändras.

**En privat incidents tillståndsändring bär en privat anteckning.** En privat incident tar inga offentliga anteckningar, så dess dialogruta för tillståndsändring fäller in **Lägg till en privat anteckning** i stället för **Lägg till en offentlig anteckning**, frågar inte om prenumeranter och erbjuder anteckningen till den som får publicera en privat anteckning på den. Massåtgärden **Ändra tillstånd** lägger till sin anteckning som en privat anteckning på varje privat incident den flyttar, och meddelar ingen om dem. En tillståndsändring som skickas via API:et med en offentlig anteckning på en privat incident avvisas helt: "The state was not changed: it comes with a public note, and this incident is private, so public notes cannot be added to it. Post the note as a private note, or leave it out."

**Skickat betyder att varje prenumerant fick det skickat.** Jobbet väntar på varje meddelande och räknar det som skickat eller misslyckat, per statussida och kanal, och radens statusmeddelande nämner de antalen. Ett misslyckat meddelande, eller ett utskick som fick slut på tid eller avbröts, gör raden till **Misslyckades**. Se [Prenumeranter och meddelanden](/docs/status-pages/subscribers#kontrollera-vad-som-skickades).

För vem som tar emot dem och hur mallarna väljs, se [Prenumeranter och meddelanden](/docs/status-pages/subscribers).

## Håll en incident borta från statussidan

Fyra separata saker avgör om en incident över huvud taget finns på en offentlig sida, och alla fyra måste vara sanna:

- **Visa incidenter** (`showIncidentsOnStatusPage`) på själva statussidan.
- **Synlig på statussidan** (`isVisibleOnStatusPage`) på incidenten — ett reglage på incidentens sida **Inställningar**. Det är sant som standard och finns inte i guiden för att deklarera; ett monitorkriterium kan sätta det med **Visa incident på statussida**. En incident som deklareras dold meddelar ingen prenumerant när den skapas; slår du på reglaget senare erbjuder redigeringsformuläret **Meddela prenumeranter att denna incident har skapats**. Se [Deklarera en incident](/docs/incidents/declaring-incidents).
- **Sidan är inom incidentens räckvidd.** Sidan visar någon av incidentens monitorer och är, om incidenten är begränsad till vissa statussidor, en av dem. En sida med **Visa bara incidenter som är begränsade till den här sidan** påslaget visar bara incidenterna som är begränsade till den. Se [En statussida per målgrupp](/docs/status-pages/one-status-page-per-audience).
- **Det aktuella tillståndet står ovanför det lösta tillståndet.** Det är det här som tar bort en incident från den aktiva delen: statussidans fråga hämtar incidenter vars aktuella tillstånd står ovanför ditt lösta tillstånd, så det lösta tillståndet och varje senare tillstånd tar bort incidenten. Du arkiverar eller stänger ingenting — du löser den, och den flyttar in i historiken.

**Privata incidenter visas aldrig.** Att slå på **Privat incident** döljer incidenten för alla statussidor, oavsett reglagen ovan, och begränsar den till dess ägare plus Projektadministratörer och Projektägare. Inget om den når heller en prenumerant på en statussida: inte dess skapande, inte dess tillståndsändringar, inte dess offentliga anteckningar och inte dess efteranalys. Bilderna i dess beskrivning, efteranalys, anpassade fält och offentliga anteckningar kan inte ses av alla medan den är privat. Den tar inte heller några offentliga anteckningar: se [Privata incidenter tar bara privata anteckningar](/docs/incidents/notes-owners-and-feed#privata-incidenter-tar-bara-privata-anteckningar).

De två reglagen hålls i takt, så att incidentens sida **Inställningar** alltid visar vad statussidorna gör:

- Att göra en incident privat stänger av **Synlig på statussidan** samtidigt.
- Att slå på **Synlig på statussidan** medan incidenten förblir privat lämnar det avstängt. För att publicera en privat incident stänger du av **Privat incident** och slår på **Synlig på statussidan** — i en sparning eller efter varandra.

Det här gäller hur incidenten än skrivs: instrumentpanelen, API:t, Terraform, ett arbetsflöde, en monitor, en incidentmall eller en sekretessregel. Ett värde som skickas som text, som `"true"`, räknas som `true`. En skrivning till många incidenter som slår på **Synlig på statussidan** — ett arbetsflödes **Update Many** till exempel — visar de som inte är privata och lämnar varje privat dold. Varje incident avgörs som den är när skrivningen når den, så en ändring av dess sekretess som landar i samma ögonblick blir aldrig överkörd: en incident sparas aldrig som både privat och synlig. En incident som skapas privat skapas dold och meddelar ingen prenumerant att den har skapats.

**Episoder följer samma regel.** En privat incidentepisod är dold för alla statussidor, vad dess reglage **Synlig på statussidan** än säger, och dess prenumeranter hör ingenting om den. På episodens sida **Inställningar** säger reglaget det och förblir avstängt medan episoden är privat. En privat incident tar aldrig med sin episod till en statussida: en episod når bara en sida genom incidenter som inte är privata.

:::details Uppgradera från en version utan de här reglerna
Incidenter och episoder som sparats som privata med **Synlig på statussidan** fortfarande påslaget från före de här reglerna får det avstängt när du uppgraderar. Inget skickas till någon. Bilderna som en sådan incident eller episod hade gjort synliga för alla görs privata igen, om inte något som dina statussidor visar fortfarande har dem i sig. Detsamma gäller bilderna i offentliga anteckningar på incidenter, episoder och underhållshändelser som dina statussidor inte visar, och som tidigare förblev synliga för alla.
:::

Hur mycket löst historik sidan behåller är en inställning på statussidan, inte på incidenten. Se [Statussidans resurser och grupper](/docs/status-pages/resources-and-groups) för hur monitorer på sidan avgör vilka incidenter som över huvud taget visas.

## Nästa steg

:::cards
- [Deklarera en incident](/docs/incidents/declaring-incidents): Välj ett starttillstånd och en allvarlighetsgrad när du deklarerar.
- [Incidentanteckningar, ägare och flöde](/docs/incidents/notes-owners-and-feed): Publicera den offentliga anteckningen som följer med en tillståndsändring.
- [Incidentinställningar och automatisering](/docs/incidents/settings): Mät tiden mellan tillstånd och matcha allvarlighetsgrader i regler.
- [Prenumeranter och meddelanden](/docs/status-pages/subscribers): Vem som får meddelandena som en tillståndsändring skickar.
:::
