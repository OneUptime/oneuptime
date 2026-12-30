# Incidentinställningar och automatisering

Konfigurationen av incidenter finns under **Incidenter**, inte under **Projektinställningar**: tillstånd och allvarlighetsgrader, mallar, anpassade fält, roller, mätningar och numrering, och reglerna som verkar på varje ny incident. Den här sidan är referensen för var och en av de sidorna, och för det som körs av sig självt i samma ögonblick som en incident deklareras.

:::cards
- [Incidentmallar](#incidentmallar): Deklarera samma sorts incident, förifylld, varje gång.
- [Anpassade fält](#anpassade-fält): Dina egna fält på varje incident, som efterfrågas när den deklareras.
- [Mätningar](#mätningar): Tiden till bekräftelse, lösning eller lindring, uträknad för varje incident.
- [Regler](#regler-som-körs-när-en-incident-skapas): Ägare, etiketter, larmning och episoder, satta automatiskt.
:::

## Var incidentinställningarna finns

Öppna **Incidenter** från menyn **Produkter** i toppfältet och fäll sedan ut **Inställningar** längst ner i dess sidomeny. **Regler** och **Inställningar** börjar båda hopfällda, så fäll ut dem innan sidorna nedan visas. Allt här hör till projektet: mallar, roller, anpassade fält och regler hör till ett projekt och gäller för varje incident som deklareras i det, på vägar som börjar med `/dashboard/{projectId}/incidents/settings/`.

| Sida                         | Vad du gör där                                                                               |
| ---------------------------- | -------------------------------------------------------------------------------------------- |
| **Statusar och allvarlighetsgrad** | Lägg till, byt namn på, ändra färg och ordning för incidentstatusar och allvarlighetsgrader, och välj om manuellt deklarerade incidenter startar bekräftade. |
| **Mallar och anteckningar** | Hantera incidentmallar, anteckningsmallar, godkännande av offentliga anteckningar, prenumerantaviseringar samt postmortem-mallar och -statusar. |
| **Fält och arbetsflöde** | Konfigurera anpassade fält, incidentroller, mätningar, beteende för länkade larm och episodmedlemskap. |
| **Numrering**                | Texten före incident- och episodnummer, som `INC-` i `INC-42`, och numret som nästa får. |
| **Datalagring**              | Hur länge lösta incidenter sparas innan de tas bort. Alla sparas tills du väljer en tid. |

Det som OneUptime AI gör på egen hand ställs inte in här: det har ett eget avsnitt, **Incidenter → AI**, på vägar som börjar med `/dashboard/{projectId}/incidents/ai/`. Dess sida **Inställningar** slår av eller på utredning av nya incidenter, automatisk åtgärd av dem (avstängd tills du slår på den), och utkast till efteranalyser, och var och en sparas så snart du slår om den; AI-reglerna som snävar in vilka incidenter som utreds och åtgärdas, och med vilka kodrepositorier och pull requests, postmortem-reglerna som väljer vilka lösta incidenter som får ett utkast och vilka mallar det följer, och de valfria gränserna som AI arbetar under, är hopfällda under **Fler inställningar**, och ingen av dem gäller förrän du sätter den. **Insikter** och **Aktivitet** finns bredvid: vad AI har lärt sig av dina incidenter, och allt den har gjort. Se [AI SRE](/docs/ai/ai-sre).

**Incidentstatus** och **Incidentallvar** beskrivs ingående i [Incidentstatusar och allvarlighetsgrader](/docs/incidents/states-and-severities) — resten av den här sidan fortsätter från **Incidentmallar**. Formulär som låter folk utanför ditt team rapportera incidenter är en egen produkt: se [Formulär](/docs/forms/index). Verktyg som själva öppnar incidenter, som [Huntress](/docs/integrations/huntress), konfigureras som arbetsflöden.

Fäll ut **Regler**, så får du nio sidor till: **Grupperingsregler**, **Jourregler**, **Ägarregler**, **Runbook-regler**, **Sekretessregler**, **Etikettregler**, **SLA-regler**, **Påminnelseregler** och **Granskningsloggar**: vem som skapade, ändrade eller tog bort någon av dessa regler, vad som ändrades och när, även borttagna regler. Reglerna beskrivs längre ner.

## Incidentmallar

En incidentmall är ett sparat skelett av en incident. I stället för att skriva samma titel, samma lista över monitorer och samma jourpolicy igen varje gång betalningsklustret vacklar sparar du den en gång och deklarerar från den. På OneUptime Cloud kräver incidentmallar planen **Growth** eller högre.

:::steps
1. Gå till **Incidenter → Inställningar → Mallar och anteckningar → Incidentmallar** (`/dashboard/{projectId}/incidents/settings/templates`). Kortet heter **Incidentmallar**.
2. Klicka på **Skapa Incidentmall**. Namnge mallen på **Mallinformation** och fyll sedan i incidenten som den deklarerar på **Incidentdetaljer**: en **Titel**, en **Incidentallvar** och en **Beskrivning**.
3. Tryck **Nästa** genom de valfria stegen — resurserna som den påverkar, dess anpassade fält och dess jourpolicyer — och fyll i det som varje incident av den sorten har gemensamt.
4. Klicka på **Skapa Incidentmall** på det sista steget. Från och med nu erbjuds mallen av **Skapa från mall** i listan över incidenter.
:::

Skapandet leder dig genom en guide i fyra steg, med två steg till när ditt projekt har anpassade incidentfält. Bara de två första frågar efter något som du måste svara på: **Nästa** går igenom de valfria stegen efter dem, och **Skapa Incidentmall** finns på det sista steget.

- **Mallinformation** — **Mallnamn** och **Mallbeskrivning**. De namnger själva mallen; de visas aldrig på incidenten.
- **Incidentdetaljer** — **Titel**, **Beskrivning** (Markdown) och **Incidentallvar**. Under **Fler fält**, vars hopfällda rubrik nämner de tre och visar var och en som är satt:
  - **Inledande incidenttillstånd** — tillståndet som incidenter som deklareras från mallen börjar i. Det börjar tomt, som på deklarationsformuläret, och dess alternativ listas i tillståndens ordning. Lämnar du det tomt, som dess platshållare säger, börjar de i det vanliga starttillståndet: projektets skapandetillstånd, det som varje ny incident börjar i. En mall som sparats med ett tillstånd behåller det.
  - **Ägare** — personerna och teamen som äger incidenter som deklareras från mallen. **Lägg till ägare** öppnar en lista med båda, samma lista som en incidents sida **Ägare**; varje val visas som ett märke som du kan ta bort. En befintlig mall visar dem på ett kort **Ägare**.
  - **Etiketter** — etiketterna som incidenter som deklareras från mallen börjar med.
- **Berörda resurser** — som på deklarationsformuläret: **Monitorer**, sedan **Ändra övervakningsstatus till**, sedan **Andra påverkade resurser** för värdarna, klustren och tjänsterna, med **Begränsa till dessa statussidor** under **Fler fält**. En mall frågar alltid efter **Ändra övervakningsstatus till**, oavsett om monitorer är valda: den gäller också monitorerna som väljs när en incident deklareras från mallen, där deklarationsformuläret visar den så snart den första monitorn har valts. En befintlig malls kort **Berörda resurser** frågar på samma sätt och visar statusen som mallen väljer, eller **Monitorer behåller sin status.** när den inte väljer någon. **Begränsa till dessa statussidor** begränsar incidenter som deklareras från mallen till några av statussidorna som visar deras monitorer — en mall `Region East outage` kan ta med sidorna för platsen Öst. En befintlig mall visar det på ett kort **Statussideomfång**, med **Redigera statussideomfång**. Se [En statussida per målgrupp](/docs/status-pages/one-status-page-per-audience).
- **Anpassade fält** — bara när ditt projekt har anpassade incidentfält: värdena som incidenter som deklareras från den här mallen börjar med. Varje fält erbjuds här, inte bara de som steget **Detaljer** frågar efter, och inget är obligatoriskt. En befintlig mall har ett kort **Anpassade fält** för att ändra dem.
- **Anpassade fält vid skapande** — också bara när ditt projekt har anpassade incidentfält: vilka av dem som steget **Detaljer** frågar efter när en incident deklareras från den här mallen, och vilka som måste fyllas i. En befintlig mall har ett kort **Anpassade fält vid skapande** för att ändra dem. Se [Anpassade fält vid skapande](#anpassade-fält-vid-skapande).
- **Jour** — **Jourpolicy**, policyerna som ska köras när en incident som skapats från den här mallen deklareras.

Några snabba regler:

- Listan över mallar visar bara **Namn** och **Beskrivning**. Rader kan inte redigeras eller tas bort från listan — öppna en mall (`/dashboard/{projectId}/incidents/settings/templates/{modelId}`) för att ändra den.
- Alla som kan redigera en mall kan ändra dess detaljer och dess berörda resurser, **Inledande incidenttillstånd** och **Ändra övervakningsstatus till** inräknade: Projektägare, Projektadministratörer och Projektmedlemmar, Incidentadministratörer och Incidentmedlemmar, och en roll med **Edit Incident Template**.
- Mallar stöder import och export i JSON, så att du kan flytta en mellan projekt.
- Utan mallar säger listan **Inga incidentmallar ännu** med **Skapa Incidentmall** direkt under.
- Utan mallar öppnar också **Skapa från mall** i listan över incidenter en dialog **Inga incidentmallar** som säger var mallar skapas, och dess knapp **Create Template** öppnar **Incidenter → Inställningar → Mallar och anteckningar → Incidentmallar**.

### Så tillämpas en mall

Det finns två vägar, och de slår ihop på samma sätt.

```mermaid title="Två sätt som en mall når en incident på"
flowchart TB
    template["Incidentmall"] --> dashboard["Instrumentpanel: Skapa från mall"]
    template --> server["Server: ett formulär eller ett arbetsflödessteg"]
    dashboard --> prefill["Förifyller deklarationsformuläret"]
    server --> merge["Fyller i det som begäran utelämnade"]
    prefill --> incident["Ny incident"]
    merge --> incident
```

- **I instrumentpanelen** — knappen **Skapa från mall** i listan över incidenter öppnar en väljare **Välj incidentmall**, och deklarationssidan läser mallen från frågeparametern `incidentTemplateId` och förifyller sedan formuläret med mallen plus dess ägarteam och ägaranvändare. Dess steg **Detaljer** följer mallens [anpassade fält vid skapande](#anpassade-fält-vid-skapande). Ägarna blir incidentens ägare utan att meddelas, innan incidentens Slack- och Microsoft Teams-kanaler skapas, så att en aviseringsregel som frågar vem som äger incidenten matchar dem, och en regel som bjuder in incidentens ägare till en ny kanal också bjuder in dem.
- **På servern** — ett [formulär](/docs/forms/on-submit#incidentmallen) som har en **Incidentmall**, och ett arbetsflödes steg **Skapa Incident (en post)** med en vald **Incidentmall**, deklarerar incidenten från mallen på servern. Steget läser mallen som Projektadministratör för arbetsflödets projekt, så en mall från ett annat projekt, eller en som har tagits bort, avvisas, och på ett abonnemang som inte omfattar incidentmallar avvisas steget med det abonnemang som det kräver. Mallens ägare blir incidentens ägare, som i instrumentpanelen. Se [Deklarera en incident från en mall](/docs/workflows/components#deklarera-en-incident-från-en-mall).

En incident som deklareras på servern registrerar mallen i `createdIncidentTemplateId`. Bara OneUptime sätter den kolumnen, för ett formulär eller ett arbetsflödessteg som nämner en mall: en API-nyckel eller en inloggad användare kan inte det, och en begäran som skickar `createdIncidentTemplateId` avvisas. För att deklarera från en mall via API:t läser du den från `/api/incident-templates` och skickar dess värden i begäran.

> [!IMPORTANT]
> Det viktiga är sammanslagningsregeln: **en mall fyller bara i ett fält som du inte har satt**. Titel, beskrivning, incidentens allvarlighetsgrad, inledande incidenttillstånd, monitorstatusen bakom **Ändra övervakningsstatus till**, monitorer, värdar, Kubernetes-kluster, Docker-värdar, Podman-värdar, tjänster, jourpolicyer, etiketter och statussidor kopieras bara från mallen när anroparen eller formuläret inte angav något. Det du sätter uttryckligen vinner alltid, även ett tillstånd: en incident som nämner sitt tillstånd börjar i det och tar fortfarande allt annat från mallen, som i instrumentpanelen. Värden i anpassade fält slås ihop ett fält i taget: mallen fyller i fälten som incidenten deklarerades utan, och ett värde som du sätter — `0`, `false` och `null` inräknade — vinner över mallens.

### Anpassade fält vid skapande

Projektets inställningar avgör vad steget **Detaljer** frågar efter när en incident deklareras: **Visa vid skapande** frågar efter ett fält, och **Obligatoriskt vid skapande** gör det obligatoriskt. En mall kan ändra båda för incidenterna som deklareras från den. Dess kort **Anpassade fält vid skapande** — och guidens steg med samma namn — listar varje anpassat incidentfält i dess **Ordning**, med en inställning var:

| Inställning      | När en incident deklareras från den här mallen                                                                                     |
| ---------------- | ---------------------------------------------------------------------------------------------------------------------------------- |
| **Standard**     | Fältet följer sina egna **Visa vid skapande** och **Obligatoriskt vid skapande**. Alternativet säger vilket, som **Standard (Obligatoriskt)**. |
| **Obligatoriskt** | Steget **Detaljer** frågar efter fältet, och det måste fyllas i. Ett ja/nej-fält måste vara påslaget.                             |
| **Valfritt**     | Steget frågar efter fältet, och det kan lämnas tomt — även när projektet kräver det.                                              |
| **Dold**         | Steget frågar inte efter fältet, även när projektet visar eller kräver det. Mallens eget värde för det tillämpas fortfarande.     |

På kortet visar ett fält som mallen sätter till **Obligatoriskt**, **Valfritt** eller **Dold** också, under sin typ, vad projektet gör med det: **Projektets standard: Obligatoriskt**, **Projektets standard: Valfritt** eller **Projektets standard: Visas inte**. Alla som kan se mallen ser det.

Använd det när incidenterna från en mall behöver ett svar som andra inte behöver — en kundnivå på en mall `Customer data exposure`, till exempel — eller för att hålla en fråga som projektet ställer överallt borta från en mall där den inte passar.

- **Lagrade per mallvariabel.** Varje inställning lagras under fältets **Mallvariabel**, som aldrig ändras, så ett namnbyte på ett fält behåller dess inställning. Ett fält som tas bort och skapas igen med samma namn får tillbaka sin inställning — till skillnad från ett formulärs frågor, som nämner ett fält efter dess ID, så att ett fält som tagits bort och skapats igen inte efterfrågas förrän det läggs till igen.
- **Redigera och Spara läser dem på nytt.** **Redigera** på kortet läser fälten och mallens inställningar igen, med en laddningsindikator i dialogen under tiden, och **Spara** läser dem en gång till och skriver bara fälten som du ändrade i den. Så en ändring som en annan administratör gjorde i andra fält under tiden behålls — även en inställning som den personen gav ett fält som skapades medan din dialog var öppen — och en ändring som du gjorde i ett fält som togs bort under tiden skrivs inte. Kortet listar sedan fälten som de är. Kan de inte läsas när du trycker på **Redigera** säger dialogen varför och erbjuder **Försök igen** i stället för **Spara**; trycker du på **Spara** säger den varför, sparar ingenting och behåller dina val.
- **Bara instrumentpanelen tillämpar dem.** Liksom **Obligatoriskt vid skapande** formar inställningarna formuläret **Deklarera incident** och inget annat. Incidenter som deklareras via API:t, av ett arbetsflöde, en monitor, Slack, Microsoft Teams eller AI är inte bundna av dem, och [formulär](/docs/forms/building) ställer egna frågor. Se [Obligatoriskt vid skapande kontrolleras bara av instrumentpanelen](#obligatoriskt-vid-skapande-kontrolleras-bara-av-instrumentpanelen).
- **Ett fält som kopieras från ett anpassat monitorfält** efterfrågas fortfarande inte när incidenten har en monitor, vad mallen än säger.
- **Alla som kan redigera incidentmallar kan ändra dem** — Projektmedlemmar och Incidentmedlemmar inräknade — även för ett fält som en Projektadministratör har gjort **Obligatoriskt vid skapande** för hela projektet. Själva inställningarna för hela projektet kräver en Projektägare, en Projektadministratör eller behörigheten **Edit Incident Custom Field**.
- **De följer med mallen.** En malls JSON-export innehåller dem, och i projektet som du importerar den till gäller de för fälten med samma **Mallvariabel**.

Via API:t är de mallens `customFieldSettings`: ett objekt med varje fälts **Mallvariabel** som nyckel, med `Required`, `Optional`, `Hidden` eller `Default` för varje fält.

```json title="customFieldSettings"
{
  "customFieldSettings": {
    "impact": "Required",
    "affected_location": "Optional",
    "additional_information": "Hidden"
  }
}
```

Ett fält som inte finns i listan följer sina egna inställningar, som med `Default`. En begäran avvisas med ett fel `400` när en nyckel inte är en giltig **Mallvariabel** — gemener, siffror och understreck — eller ett värde inte är ett av de fyra. En nyckel som inte matchar något fält behålls, och ignoreras.

## Anteckningsmallar

Anteckningsmallar ger de som ingriper färdig text till uppdateringar om incidenten, så att en uppdatering på statussidan klockan tre på natten inte skrivs från grunden av någon som är halvsovande. På OneUptime Cloud kräver anteckningsmallar planen **Growth** eller högre.

:::steps
1. Gå till **Incidenter → Inställningar → Mallar och anteckningar → Anteckningsmallar** (`/dashboard/{projectId}/incidents/settings/note-templates`). Kortet heter **Mallar för offentliga eller privata anteckningar för incidenter** — ett enda bibliotek tjänar båda sorternas anteckningar.
2. Klicka på **Skapa Anteckningsmall för incidenter** och fyll i dess enda sida: **Mallnamn** och **Mallbeskrivning**, båda obligatoriska, och sedan själva **Anteckning**, i Markdown, obligatorisk: texten som en anteckning börjar med när mallen väljs.
3. Spara den. Mallen erbjuds av **Mallar** på båda anteckningssidorna, och av **Välj anteckningsmall** i dialogerna **Bekräfta incident** och **Lös incident**.
:::

Liksom incidentmallar skapas och visas raderna i stället för att redigeras i listan; öppna en mall för att ändra den.

**Variabler.** En anteckningsmall kan innehålla variabler som fylls i med incidentens värden när mallen väljs, så att författaren ser — och fortfarande kan ändra — den färdiga texten innan den publiceras:

| Variabel                            | Fylls i med                                                        |
| ----------------------------------- | ------------------------------------------------------------------ |
| `{{incident.title}}`                | Incidentens titel.                                                 |
| `{{incident.number}}`               | Dess nummer, till exempel `INC-42` eller `#42`.                    |
| `{{incident.severity}}`             | Dess allvarlighetsgrad.                                            |
| `{{incident.state}}`                | Dess aktuella tillstånd.                                           |
| `{{incident.startedAt}}`            | När den deklarerades, i författarens tidszon, med tidszonen angiven. |
| `{{incident.labels}}`               | Dess etiketter, avgränsade med kommatecken.                        |
| `{{incident.affectedStatusPages}}`  | Statussidorna som den visas på och meddelar, som författaren kan se. |
| `{{incident.customFields.<key>}}`   | Ett anpassat fälts värde, via fältets **Mallvariabel**, som redigeraren **Anteckning** listar under **Mallvariabler** efter fältets namn. |

Anpassade fält skrevs tidigare som `{{customFields.<key>}}`; mallar som fortfarande använder det fylls i på samma sätt. En variabel som inte har något värde, eller som inte finns i listan, står kvar exakt som den skrevs, så att författaren kan fylla i den. Värden infogas som text: en incidents titel kan inte bli en bild, HTML eller en länk vars text döljer vart den går i den publicerade anteckningen, även om en adress i den fortfarande visas som en länk till den adressen. Ett anpassat fält **Formaterad text (Markdown)** infogas som den Markdown som det är.

> [!IMPORTANT]
> Variablerna för anpassade fält, etiketter och statussidor fyller i ditt teams egna poster, varje anpassat fält, oavsett om det är markerat med **Ta med i aviseringar till prenumeranter** eller inte, och ett enda bibliotek tjänar även offentliga anteckningar, som visas på incidentens statussidor och skickas via e-post till deras prenumeranter. Läs den ifyllda texten innan du publicerar en offentlig anteckning.

**Infoga en variabel.** Du behöver aldrig skriva en variabels namn. Redigeraren **Anteckning** erbjuder variablerna på tre sätt, och vart och ett infogar variabeln där markören står:

- **Mallvariabler**, hopfällt under redigeraren: öppna det för att se varje variabel med det som den fylls i med — projektets anpassade incidentfält efter namn — och klicka på en.
- **Infoga variabel**, i slutet av redigerarens verktygsfält: samma lista, med en sökruta.
- Att skriva `{{` i anteckningen öppnar listan under markören. Fortsätt skriva för att snäva in den, välj med piltangenterna och tryck på Enter eller Tab för att infoga variabeln; Escape stänger listan.

Samma lista, knapp och `{{` följer med de andra mallarna som har variabler: en SLA-regels anteckningspåminnelser, en grupperingsregels för incidenter eller larm episodtitel och episodbeskrivning, en monitorregels incident- och larmbeskrivning och åtgärdsanteckningar, en SLO-förbrukningsregels mallar och en statussidas anpassade mallar för aviseringar till prenumeranter.

Anteckningsmallar dyker upp där du faktiskt behöver dem: bekräftelsedialogerna **Bekräfta incident** och **Lös incident** erbjuder båda **Välj anteckningsmall** ovanför fältet **Offentlig anteckning**, hopfällt under **Lägg till en offentlig anteckning**. Se [Incidentanteckningar, ägare och flöde](/docs/incidents/notes-owners-and-feed) för hur offentliga och privata anteckningar skiljer sig åt.

## Godkännande av offentliga anteckningar

**Godkännande av offentliga anteckningar** låter offentliga anteckningar på incidenter och incidentepisoder godkännas innan de publiceras, för de uppdateringar som behöver ett extra par ögon innan kunderna läser dem. Det är avstängt i varje projekt tills du slår på det.

:::steps
1. Gå till **Incidenter → Inställningar → Mallar och anteckningar → Godkännande av offentliga anteckningar** (`/dashboard/{projectId}/incidents/settings/public-note-approval`).
2. Klicka på **Lägg till Godkännandesteg** under **Vem godkänner** och välj stegets **Godkännare**: personer, team eller båda, där vem som helst av dem kan godkänna en anteckning för steget. Ett **Namn**, som Juridik, är valfritt: anteckningar som väntar på steget visar det.
3. Slå på **Kräv godkännande innan offentliga anteckningar publiceras**. Från och med då väntar en ny offentlig anteckning, liksom en redigering av en publicerad, tills den har godkänts.
:::

De flesta projekt behöver ett steg. Lägg till ett till när en anteckning behöver ett andra godkännande, till exempel från ert juridiska team efter er supportansvarige. Stegen godkänns i listans ordning, som du ändrar genom att dra, och en anteckning publiceras när det sista godkänner den.

- **Varje steg nämner någon.** Ett steg behöver minst en person eller ett team, och godkännande kan inte slås på förrän ett steg nämner någon.
- **Det sista steget stannar kvar medan godkännande är påslaget.** För att ta bort det stänger du först av godkännande eller lägger till ett annat steg.
- **Ändringar gäller direkt.** Vem som får godkänna läses när någon tar ställning, och anteckningar som redan väntar följer dina ändringar. När du lägger till, tar bort eller flyttar steg, eller ändrar vem ett steg nämner, tillfrågas alla som nu kan godkänna en väntande anteckning och inte har tillfrågats om den än via sina aviseringsinställningar, och detsamma gäller den som går med i ett team som steget en anteckning väntar på nämner. Ingen tillfrågas två gånger om samma steg i en anteckning. Den som tas bort från steget, eller ur dess team, kan inte längre ta ställning till anteckningen, och deras meddelande om den i Slack, Microsoft Teams eller Mattermost säger det. En anteckning behåller de godkännanden den har.
- **Ingen godkänner sin egen anteckning, eller två steg av en anteckning.** Den som skickade en anteckning för godkännande kan varken godkänna eller avvisa den, och den som godkände ett av dess steg kan inte godkänna ett annat.
- **Konfigurera innan godkännare är ombord.** Tilldela steget till ett eget team (med behörighet att läsa incidenter och offentliga anteckningar) — lämna det tomt för att hålla kvar alla offentliga anteckningar tills godkännare går med, eller lägg till minst två tillfälliga reservgodkännare och ta bort dem när de ordinarie godkännarna är på plats. När ett steg ännu saknar aktiva projektmedlemmar (ett tomt team, väntande inbjudningar eller tidigare medlemmar) markeras steget med **Inga aktiva godkännare ännu**, och reglaget, redigeraren och väntande anteckningar varnar om att anteckningar väntar tills någon går med.

Bara Projektägare och Projektadministratörer kan ändra de här inställningarna, och alla som läser anteckningarna kan se vem som godkänner dem. **Schemalagt underhåll → Inställningar → Godkännande av offentliga anteckningar** är samma sida för underhållshändelser, med en egen brytare och egna steg. Vad en anteckning gör medan den väntar, och hur godkännare tar ställning, står under [Godkännande av offentliga anteckningar](/docs/incidents/notes-owners-and-feed#godkännande-av-offentliga-anteckningar).

## Aviseringar till prenumeranter

När någon deklarerar en incident börjar **Meddela statussideprenumeranter** ikryssad, så statussidans prenumeranter får höra om incidenten om inte den som deklarerar den kryssar ur rutan. Om ditt team arbetar med en incident innan någon utanför får höra om den kan du i stället låta rutan börja oikryssad: gå till **Incidenter → Inställningar → Mallar och anteckningar → Aviseringar till prenumeranter** (`/dashboard/{projectId}/incidents/settings/subscriber-notifications`) och slå av **Meddela statussideprenumeranter som standard**. Det är påslaget i alla projekt tills du slår av det, och sparas så snart du slår om det. Bara Projektägare och Projektadministratörer kan ändra det; för alla andra är reglaget låst och säger vilken behörighet det kräver.

Så länge det är avslaget börjar rutan oikryssad på **Deklarera ny incident**, oavsett om incidenten deklareras från incidentlistan, en mall, ett larm eller en monitor, och beskrivningen säger att den inte är markerad som standard i det här projektet. Prenumeranterna meddelas bara om den som deklarerar kryssar i den. På sammanfattningen, innan du skickar, står **Ändra till Ja** bredvid dess **Nej** och kryssar i rutan utan att du går tillbaka till **Berörda resurser**. Det erbjuds inte för en privat incident, som ingen statussida visar. Reglaget ändrar bara hur rutan börjar: incidenten sparar hur rutan lämnades, och en incident som deklarerades utan avisering förblir tyst, som [Deklarera en incident](/docs/incidents/declaring-incidents) beskriver.

Incidentformulären i Slack och Microsoft Teams frågar också: deras ruta börjar som reglaget säger, incidenten deklareras som rutan lämnas, och meddelandet som bekräftar den säger om statussidans prenumeranter meddelas, med statussidorna vid namn, eller varför inte. En incident som du ber OneUptime AI att deklarera följer reglaget: där frågas inget om prenumeranter, så medan reglaget är av deklareras den utan att meddela dem, och du kan berätta för dem senare med en offentlig anteckning. Incidenter som skapas på andra sätt — av monitorer, eller via API:t, Terraform eller arbetsflöden — behåller sin egen `shouldStatusPageSubscribersBeNotifiedOnIncidentCreated`, som meddelar prenumeranterna om den inte är `false`. Via API:t är reglaget projektets fält `notifyStatusPageSubscribersOfNewIncidentsByDefault`.

## Mallar för efteranalys

En mall för efteranalys är skelettet till rapporten som du tar fram efter en incident — dina rubriker, dina uppmaningar, dina återkommande frågor — så att varje genomgång i projektet följer samma form. På OneUptime Cloud kräver mallar för efteranalys planen **Growth** eller högre.

:::steps
1. Gå till **Incidenter → Inställningar → Mallar och anteckningar → Postmortem-mallar** (`/dashboard/{projectId}/incidents/settings/postmortem-templates`). Kortet heter **Postmortem-mallar**.
2. Klicka på **Skapa Mall för efteranalys av incidenter** och fyll i dess enda sida: **Mallnamn** och **Mallbeskrivning**, båda obligatoriska, och sedan **Mall för efteranalys**, själva texten, i Markdown, obligatorisk.
3. Spara den. Varje incidents sida **Efteranalys** erbjuder nu **Tillämpa mall**: i menyn **⋯** på kortet **Efteranalys**, och i **Börja med**, under efteranalysen, så länge den är tom.
:::

Du tillämpar en från incidenten, inte från inställningarna. Öppna en incident, välj **Efteranalys** i dess sidomeny (`/dashboard/{projectId}/incidents/{incidentId}/postmortem`), och använd **Tillämpa mall**. Det öppnar en dialog **Tillämpa mall för efteranalys** med en rullgardinsmeny **Välj mall**; en tom efteranalys får mallen du väljer direkt, för alla som skriver den, och du ändrar den som dina egna ord. En skriven efteranalys frågar först, med **Ersätta efteranalysen?**, och sparar det den sa i sin versionshistorik, så att du kan återställa det. Incidentepisoder har också en sida **Efteranalys** och hämtar från samma mallbibliotek: där öppnas mallen i dialogen **Redigera obduktion**, så att du kan ändra den innan du sparar. **Tillämpa mall** visas bara när projektet har en mall för efteranalys; finns det bara en är den redan vald. En mall ändrar bara vad efteranalysen säger, så om den finns på statussidan, när den publicerades och dess bilagor förblir som de var.

## Efteranalysstatusar

Varje incidents efteranalys har en av projektets efteranalysstatusar, så att **Incidenter → Efteranalyser** kan visa vilka efteranalyser som fortfarande saknas. Redigera dem under **Incidenter → Inställningar → Mallar och anteckningar → Efteranalysstatusar** (`/dashboard/{projectId}/incidents/settings/postmortem-statuses`): ett nytt projekt har **Inte påbörjad**, **Utkast**, **Slutförd** och **Behövs inte**, och du lägger till egna, till exempel **Under granskning**, med **Skapa Efteranalysstatus**. På OneUptime Cloud krävs planen **Growth** eller högre för att lägga till eller ändra en status.

**Inte påbörjad**, **Utkast** och **Slutförd** är inbyggda: OneUptime flyttar efteranalyser till dem allteftersom de skrivs och publiceras, så de kan byta namn men inte tas bort eller arkiveras. Var en status står avgör om en efteranalys i den fortfarande saknas, vilket visas under **Räknas som**. Se [Efteranalyser](/docs/incidents/postmortems#följ-hur-långt-varje-efteranalys-har-kommit).

## Anpassade fält

Med anpassade fält bär du dina egna metadata på varje incident — namnet på en intern tjänst, en referens till ett ändringsärende, en kundnivå — och ställer samma frågor varje gång en incident deklareras, som dess påverkan och när den väntas vara löst. På OneUptime Cloud kräver anpassade fält planen **Growth** eller högre.

:::steps
1. Gå till **Incidenter → Inställningar → Fält och arbetsflöde → Anpassade fält** (`/dashboard/{projectId}/incidents/settings/custom-fields`). Sidan heter **Anpassade incidentfält** och listar fälten i deras **Ordning**, vart och ett bara med sitt **Fältnamn** och sin **Fälttyp**.
2. Klicka på **Skapa Anpassat fält för incidenter** och fyll i dess **Fältnamn**, **Fältbeskrivning** och **Fälttyp** — och, för en rullgardinsmenytyp, dess alternativ, direkt under typen.
3. För att fråga efter fältet varje gång en incident deklareras öppnar du **Fler fält** och slår på **Visa vid skapande**, och **Obligatoriskt vid skapande** om det måste besvaras.
4. Spara det och dra sedan raden i dess grepp dit där fältet ska stå. **Redigera** på ett fälts rad öppnar resten av dess inställningar.
:::

Att skapa ett fält frågar efter dess **Fältnamn**, **Fältbeskrivning** och **Fälttyp** på en sida — och, för en rullgardinsmenytyp, dess alternativ, direkt under typen. Ett nytt fälts värden skrivs in. Allt annat finns under **Fler fält**, som börjar hopfällt oavsett om du skapar eller redigerar ett fält; hopfällt nämner rubriken vad som finns i det och visar vad som är satt. För att skapa ett fält som kopierar sitt värde från ett anpassat monitorfält i stället öppnar du menyn **Mer** (**⋯**) bredvid **Skapa Anpassat fält för incidenter** och väljer **Skapa mappat anpassat fält** — se [Fält som kopieras från en monitor](#fält-som-kopieras-från-en-monitor).

Varje definition har:

- **Fältnamn** — obligatoriskt, minst två tecken. Platshållaren föreslår ett slug-liknande namn som `internal-service`.
- **Fältbeskrivning** — valfritt.
- **Fälttyp** — obligatoriskt. Den avgör hur data matas in; typerna listas nedan. Rullgardinsmenytyper behöver också sina alternativ.
- **Alternativ för rullgardinsmeny** — värdena som visas i rullgardinsmenyn, vart och ett med en valfri färg: den lilla knappen bredvid ett alternativ visar dess färg och öppnar samma namngivna färger som alla andra färgfält, med **Ingen färg** först och **Anpassad färg** för en exakt kod. Dra ett alternativ i greppet i början av dess rad för att ändra var det står. Alternativ kan läggas till, byta namn och tas bort efter att incidenter har värden; se [Ändra en rullgardinsmenys alternativ](#ändra-en-rullgardinsmenys-alternativ).
- **Ordning** — var fältet visas bland incidentens anpassade fält: på incidentens sida **Anpassade fält**, i steget **Detaljer** och i meddelanden till prenumeranter. Det finns inget tal att skriva in: dra ett fält i greppet i början av dess rad för att flytta det uppåt eller nedåt, och ett nytt fält läggs till sist. Dragning är avstängd medan ett filter eller en sökning snävar in listan.
- **Visa vid skapande** — under **Fler fält**. Frågar efter fältet i steget **Detaljer** när en incident deklareras från instrumentpanelen (se [Deklarera en incident](/docs/incidents/declaring-incidents)). En incidentmall kan ge vilket fält som helst ett startvärde, visat vid skapande eller inte, och kan fråga efter ett fält eller utelämna det för incidenterna som deklareras från den — se [Anpassade fält vid skapande](#anpassade-fält-vid-skapande). [Formulär](/docs/forms/building#anpassade-fält) följer det inte: ett formulär frågar bara efter fälten som har lagts till i det.
- **Obligatoriskt vid skapande** — under **Fler fält**, erbjuds så snart **Visa vid skapande** är påslaget. Steget **Detaljer** låter dig inte deklarera incidenten förrän fältet är ifyllt, och ett fält **Boolesk** måste vara påslaget. Instrumentpanelen är det enda stället där det kontrolleras; se [Obligatoriskt vid skapande kontrolleras bara av instrumentpanelen](#obligatoriskt-vid-skapande-kontrolleras-bara-av-instrumentpanelen).
- **Ta med i aviseringar till prenumeranter** — under **Fler fält**. Skickar fältet och dess värde till statussidans prenumeranter med incidentens meddelanden: standardmeddelandena via e-post, i Slack och i Microsoft Teams och webhooks, men inte sms. Prenumeranter finns oftast utanför ditt team, så slå bara på det för fält som kan delas säkert. Se [Prenumeranter och meddelanden](/docs/status-pages/subscribers#incidenter).
- **Mallvariabel** — nyckeln som en mall når fältet med, `{{incident.customFields.<key>}}`, i anteckningsmallar och anpassade mallar för aviseringar till prenumeranter. Den bildas från fältets namn när fältet skapas — gemener, siffror och understreck, så `Expected Resolution` blir `expected_resolution`, med `_2`, `_3` och så vidare tillagt när ett annat fält redan har nyckeln — och den ändras inte när fältet byter namn. Ingen sätter den för hand: API:t ignorerar ett värde som skickas för den. Mallar som har skrivits med den äldre `{{customFields.<key>}}` fortsätter att fungera. Du behöver aldrig slå upp den: redigerarna som infogar den — en anteckningsmalls **Anteckning** och en statussidas anpassade mallar för aviseringar till prenumeranter för incidenthändelser — listar varje fälts variabel under **Mallvariabler**, efter fältets namn. Ett fälts formulär **Redigera** visar den också, skrivskyddad, längst ner i **Fler fält**, med en knapp som kopierar den.

**Ordning**, **Visa vid skapande**, **Obligatoriskt vid skapande**, **Ta med i aviseringar till prenumeranter** och **Mallvariabel** finns bara på anpassade incidentfält. De anpassade fälten på monitorer, larm, underhållshändelser och de andra resurserna har dem inte.

Definitionerna finns i en egen modell; värdena finns på själva incidenten i kolumnen `customFields`. På en enskild incident fyller du i dem från **Anpassade fält** i incidentens sidomeny (`/dashboard/{projectId}/incidents/{incidentId}/custom-fields`), där fälten listas i sin **Ordning**. Incidentmallar behåller värden för samma fält i sina egna `customFields`.

**En lucka som är värd att känna till.** Definitioner av anpassade incidentfält är den enda delen av incidentfamiljen utan utlösare för arbetsflöden — se avsnittet om arbetsflöden nedan.

### Fälttyper

| Fälttyp                                    | Matas in som                                          | Bra för                                            |
| ------------------------------------------ | ----------------------------------------------------- | -------------------------------------------------- |
| **Text**                                   | En rad text                                           | En referens till ett ändringsärende, namnet på en intern tjänst |
| **Tal**                                    | Ett tal                                               | Uppskattad varaktighet i minuter, påverkade användare |
| **Boolesk**                                | Ett ja/nej-reglage                                    | En bekräftelse, "kundnära"                         |
| **Rullgardinsmeny (enkelval)**             | Ett alternativ från en lista                          | Påverkan, region                                   |
| **Rullgardinsmeny (flerval)**              | Flera alternativ från en lista                        | Påverkade system                                   |
| **Datum**                                  | Ett datum                                             | Ett datum för förnyelse av ett avtal               |
| **Datum och tid**                          | Ett datum och en tid på dagen                         | Förväntad lösning                                  |
| **Lång text**                              | Flera rader oformaterad text                          | Påverkade användare eller system, ytterligare information |
| **Formaterad text (Markdown)**             | Formaterad text, i Markdown-redigeraren med dess visuella läge | En tillfällig lösning med länkar och listor |
| **Fil** | En fil, släppt på fältet eller vald | En signerad ändringsbegäran, en skärmbild |
| **Flera filer** | Upp till 10 filer | Skärmbilder, loggar och paketinspelningar |

**Lång text** och **Formaterad text (Markdown)** finns för de anpassade fälten på varje resurs, inte bara incidenter. Ett värde med formaterad text lagras som den Markdown som det skrevs i. Det finns ingen typ med alternativknappar eller en grupp av kryssrutor: använd en **Rullgardinsmeny (enkelval)**, en **Rullgardinsmeny (flerval)** eller en **Boolesk**.

### Filfält

Ett fält av typen **Fil** rymmer en fil och ett fält av typen **Flera filer** upp till 10. På incidentens sida **Anpassade fält** släpper du filer på fältet eller klickar på det för att välja dem: **Ersätt** byter filen i ett fält av typen **Fil**, och **Ta bort** tar ut en fil. Sidan visar varje fil med namn och storlek, och ett klick på den laddar ned den. De anpassade fälten på alla andra resurser tar emot filer på samma sätt.

| Vad | Gräns |
| --- | --- |
| En fil | 10 MB |
| Ett fält av typen **Flera filer** | 10 filer, 50 MB totalt |
| Filtyper | PDF-, Word-, RTF-, Excel-, PowerPoint- och OpenDocument-filer, bilder (PNG, JPEG, GIF, WebP, BMP, TIFF, AVIF och HEIC), ren text, Markdown-, CSV- och JSON-filer, ZIP-arkiv och paketinspelningar |

- **Kontrolleras efter innehållet.** En fil måste innehålla det som dess typ säger, så en webbsida som döpts om till `report.pdf` avvisas. SVG-bilder tas inte emot, eftersom de kan innehålla skript.
- **Bara ditt projekts filer.** Ett fält tar bara emot filer som laddats upp i incidentens eget projekt.
- **Laddas ned, öppnas aldrig på sidan.** Bara den som får se incidenten och dess anpassade fält kan ladda ned dess filer.
- **Namngivna, inte länkade, överallt annars.** Incidentlistan och dess CSV-export, flödet, anteckningsmallar och prenumerantmeddelanden visar ett filfält som namnen på dess filer. Listans filter frågar om fältet **Har filer** eller har **Inga filer**. Slack och Microsoft Teams utelämnar filfält bland de anpassade fält som de låter dig redigera: lägg till filer i OneUptime.
- **Raderas så snart ingenting håller dem.** En fil som tas bort eller ersätts, och filerna i en raderad incident, raderas, om inte något annat, till exempel en annan incident eller en mall, fortfarande håller dem.
- **Via API:et och Terraform.** Ladda upp filen med `POST /api/file` i incidentens projekt med dess `name`, dess `fileType` och byten i base64 i `file`, och sätt sedan fältet till det `_id` som returneras. Fältet läses tillbaka som filerna det rymmer, var och en med sin `fileId`, `name`, `fileType` och `size`. I Terraform skriver du varje fil som `{ fileId = oneuptime_file.contract.id }`, så att planen stämmer med det fältet läses tillbaka som.

### Obligatoriskt vid skapande kontrolleras bara av instrumentpanelen

**Obligatoriskt vid skapande** håller tillbaka formuläret **Deklarera incident**, och inget annat. Incidenter som en monitor, API:t, Slack, Microsoft Teams eller AI öppnar kan inte fylla i ett formulär, så de skapas med fältet tomt. När en incident väl finns förblir varje fält valfritt på dess sida **Anpassade fält**, så att någon som rättar ett värde mitt under ett avbrott aldrig ombeds fylla i alla andra. Se det som en påminnelse för dem som deklarerar incidenter, inte som ett löfte om att varje incident har ett värde.

En malls [anpassade fält vid skapande](#anpassade-fält-vid-skapande) är likadana: de formar formuläret **Deklarera incident** och inget annat. [Formulär](/docs/forms/building#obligatoriska-frågor) är undantaget, eftersom servern kontrollerar ett formulärs frågor **Obligatoriskt** när formuläret skickas.

### Fält som kopieras från en monitor

Ett anpassat fält kan ta sitt värde från ett anpassat fält på incidentens monitorer i stället för att få det inskrivet — en region eller en kundnivå som dina monitorer redan registrerar, till exempel. För att skapa ett öppnar du menyn **Mer** (**⋯**) bredvid **Skapa Anpassat fält för incidenter** och väljer **Skapa mappat anpassat fält**. Det frågar efter tre saker:

- **Monitorfält** — det anpassade monitorfältet som ska kopieras. Vartenda ett erbjuds, vart och ett med sin typ under sitt namn. Det nya fältet får den typen, och en rullgardinsmenys alternativ, så att de två alltid stämmer överens.
- **Fältnamn** — börjar som monitorfältets namn, tills du skriver ett annat.
- **Fältbeskrivning** — valfritt.

Värdet fylls i när en incident skapas med en monitor, och hålls uppdaterat när monitorns värde ändras. När en incidents monitorer har olika värden lämnas ett fält med ett enda värde som det är, och ett flervalsfält får alla. Kopiering rensar aldrig ett värde: en incident utan monitor behåller det som har skrivits in på den, och att rensa monitorns värde lämnar kopiorna i fred. Steget **Detaljer** frågar inte efter ett kopierat fält när incidenten har en monitor.

För att kopiera ett befintligt fälts värde från en monitor, ändra vilket monitorfält det kopierar, eller gå tillbaka till att skriva in det, öppnar du **Redigera** på fältets rad och använder **Hämta värde från** under **Fler fält**. Anpassade fält på larm och schemalagt underhåll kan kopiera från sina monitorer på samma sätt.

### Värden i anpassade fält via API:t

På `POST /api/incident` och vid uppdateringar av en incident är `customFields` ett objekt med varje fälts **Fältnamn** som nyckel:

```json title="customFields"
{
  "customFields": {
    "Impact": "Major",
    "Estimated Duration": 90,
    "Acknowledgement": true,
    "Expected Resolution": "2026-10-01T14:30:00.000Z"
  }
}
```

En uppdatering ersätter värdena i alla incidentens anpassade fält: varje fält som den utelämnar förlorar sitt värde, och en fil som bara det fältet hade raderas med det. Om du vill ändra ett fält och behålla de andra läser du incidentens `customFields`, ändrar ditt fält i dem och skickar alla.

När en användare eller en API-nyckel skapar eller uppdaterar en incident måste varje värde som begäran sätter eller ändrar passa sitt fält, annars avvisas begäran med ett fel `400` som nämner fältet och värdet som det fick:

| Fälttyp                                                            | Accepterar                                                     |
| ------------------------------------------------------------------ | -------------------------------------------------------------- |
| **Text**, **Lång text**, **Formaterad text (Markdown)**            | Text. Ett tal, `true` eller `false` lagras som det skickades.  |
| **Tal**                                                            | Ett tal, eller text som är ett, som `"42"`.                    |
| **Boolesk**                                                        | `true` eller `false`, eller texten `"true"` eller `"false"`.   |
| **Datum**, **Datum och tid**                                       | Ett datum, helst som ISO 8601-text.                            |
| **Rullgardinsmeny (enkelval)**                                     | Ett av dess alternativ.                                        |
| **Rullgardinsmeny (flerval)**                                      | En lista över dess alternativ, eller ett enda alternativ för sig. |
| **Fil** | En fils id, eller `{ "fileId": "<id>" }`, för en fil som laddats upp i incidentens projekt. |
| **Flera filer** | En lista med dem, upp till 10, eller en ensam. |

För en **Rullgardinsmeny (flerval)** nämner avvisningen de första 10 posterna som inte finns bland dess alternativ, och sedan hur många fler det finns.

Vad som inte kontrolleras, så att befintliga integrationer fortsätter att fungera:

- **Värden som begäran lämnar som de är.** Kortet **Anpassade fält** skickar tillbaka varje värde när du sparar ett av dem, så ett värde som lagrades innan de här kontrollerna fanns, eller ett alternativ i en rullgardinsmeny som har tagits bort sedan dess, hindrar dig aldrig från att spara de andra. Ett flervalsfält behåller posterna som det redan hade.
- **Nycklar som inte är namnet på ett anpassat incidentfält**, som `jiraIssueKey` som [Jira-integrationen](/docs/integrations/jira) skriver.
- **Tomma värden.** `null` eller en tom sträng rensar ett fält.
- **Värden som kopieras från ett anpassat monitorfält**, och skrivningar som OneUptime gör själv.
- **Obligatoriskt vid skapande.** API:t frågar aldrig efter ett fält.

En incident som ett formulär eller ett arbetsflödes steg **Skapa Incident (en post)** deklarerar från en mall (`createdIncidentTemplateId`) börjar med mallens värden i anpassade fält, sammanslagna ett fält i taget under de som den skickar (se [Så tillämpas en mall](#så-tillämpas-en-mall)). En API-nyckel kan inte deklarera från en mall: en begäran som skickar `createdIncidentTemplateId` avvisas.

### Byt namn på ett fält

Värden lagras under fältets namn, så ett namnbyte på ett fält måste flytta dem. När du sparar ett nytt **Fältnamn** flyttar OneUptime fältets värde till det nya namnet på varje incident och varje incidentmall i projektet, och uppdaterar de sparade vyerna av listan över incidenter som visar fältet eller filtrerar på det. Flytten startar inget arbetsflöde **Vid uppdatering: Incident**, och den ändrar inte någon incidents tid för senaste uppdatering. Fältets **Mallvariabel** förblir som den var, så anteckningsmallar, anpassade mallar för aviseringar till prenumeranter och webhook-integrationer som använder den fortsätter att fungera. De anpassade fälten på alla andra resurser byter namn på samma sätt, och ett fält som kopierar ett monitorfält fortsätter att kopiera det under det nya namnet.

Två namnbyten avvisas: ett till ett namn som ett annat anpassat incidentfält redan har (jämfört utan hänsyn till versaler och gemener), och en API-begäran som skulle byta namn på flera fält på en gång. Arbetsflöden och API-klienter som läser eller skriver ett värde efter fältets gamla namn måste ändras till det nya.

Efter ett namnbyte innehåller fältet bara sina egna värden. Att ta bort ett fält lämnar dess värden kvar på incidenterna som hade dem, så incidenter kan fortfarande ha värden under det nya namnet från ett fält som togs bort; namnbytet rensar dem, i stället för att visa dem som det här fältets svar eller skicka dem till prenumeranter. Varje incident och mall flyttas tillsammans: misslyckas flytten ändras ingen av dem, fältet behåller sitt gamla namn och sparningen rapporterar ett fel, så att du helt enkelt kan försöka igen. Ett fält som **skapas** med ett borttaget fälts namn är annorlunda: det visar värdena som det fältet lämnade efter sig, och skickar dem till prenumeranterna så snart **Ta med i aviseringar till prenumeranter** är påslaget.

Att ta bort ett fält lämnar frågorna som frågar efter det kvar i varje [formulär](/docs/forms/building#anpassade-fält) i projektet, men de ställs inte längre: formulärbyggaren markerar var och en så att du kan ta bort den. Ett fält som skapas igen med samma namn är ett nytt fält, och efterfrågas inte i ett formulär förrän någon lägger till det där. Incidentmallar behåller sin inställning **Anpassade fält vid skapande** för det.

### Ändra en rullgardinsmenys alternativ

Alternativen i ett fält **Rullgardinsmeny (enkelval)** eller **Rullgardinsmeny (flerval)** kan ändras när som helst: öppna **Redigera** på fältets rad. En incident lagrar texten för alternativet som den fick, så vad en ändring gör med incidenterna som har ett alternativ beror på ändringen:

| Vad du gör med ett alternativ            | Vad som händer med incidenterna som har det                                                                        |
| ---------------------------------------- | ------------------------------------------------------------------------------------------------------------------ |
| **Lägger till** ett                      | Ingenting. Det erbjuds från och med nu.                                                                            |
| **Byter namn** på det (ändrar texten)    | De visar det nya namnet. Under alternativet säger formuläret hur många incidenter som kommer att göra det.          |
| **Tar bort** det (papperskorgen bredvid) | De behåller det, visat som _inte längre ett alternativ_, om du inte väljer ett annat alternativ för dem under **Inte längre alternativ**. |
| **Drar** det i greppet                   | Ingenting. Bara ordningen som alternativen listas i ändras.                                                        |

När formuläret öppnas räknar det hur många incidenter som har varje värde. **Inte längre alternativ** listar varje alternativ som du tar bort och som en incident fortfarande har, och varje värde som incidenter har och som aldrig var ett alternativ (ett som skrivits via API:t, till exempel), vart och ett med hur många incidenter som har det. För vart och ett kan du behålla det som det är eller välja alternativet som de incidenterna ska ha i stället. **Ångra** lägger tillbaka ett alternativ som du tog bort av misstag.

När du sparar flyttas ett alternativ med nytt namn och ett värde som du väljer ett alternativ för: på varje incident och incidentmall i projektet, i de sparade vyerna av listan över incidenter som filtrerar på dem, och i svaren som [formulärmallar](/docs/forms/building) ger för fältet. En fråga i ett formulär som bara visas för det alternativet visas även i fortsättningen för det. Liksom för ett fält med nytt namn startar flytten inget arbetsflöde **Vid uppdatering: Incident** och ändrar inte någon incidents tid för senaste uppdatering; misslyckas den flyttas ingenting och fältet behåller sina gamla alternativ. Arbetsflöden, API-klienter och Terraform-konfigurationer som skriver ett alternativ efter dess gamla text behöver den nya texten.

En incident vars värde dess fält inte längre erbjuder visar värdet, markerat som _inte längre ett alternativ_, på sin sida **Anpassade fält** och i listan över incidenter. Att redigera dess andra fält behåller det; välj ett annat alternativ för att ändra det.

De anpassade fälten på alla andra resurser fungerar på samma sätt: monitorer, larm, underhållshändelser, statussidor, jourpolicyer, team, teammedlemmar och lagerobjekt. Att byta namn på ett alternativ i ett monitorfält, eller lägga till ett, gör samma sak med incident-, larm- och underhållsfälten som kopierar det (se [Fält som kopieras från en monitor](#fält-som-kopieras-från-en-monitor)), så att de fortsätter att erbjuda varje värde som de kopierar.

Via API:t skickar du den nya listan som `dropdownOptions`, och namnbytena i `miscDataProps`:

```json
{
  "data": { "dropdownOptions": "Facility Alpha\nFacility B" },
  "miscDataProps": {
    "renamedDropdownOptions": [{ "from": "Facility A", "to": "Facility Alpha" }]
  }
}
```

Varje `to` måste vara ett av fältets alternativ när det har sparats, och varje `from` kan bara byta namn en gång. Utan `renamedDropdownOptions` ändras listan och varje lagrat värde förblir som det är, vilket också är vad som händer när du ändrar `dropdown_options` i Terraform.

### Terraform

Inställningarna finns på resursen `oneuptime_incident_custom_field` som `sort_order`, `show_on_create`, `is_required_on_create` och `include_in_subscriber_notifications`. `variable_key` är skrivskyddad: nyckeln som OneUptime bildade när fältet skapades.

Utelämna `sort_order`, så hamnar ett nytt fält sist i listan. Ett tal du anger behålls som du skrev det, och inget annat fält flyttas för det, inte ens när ett annat fält redan har det: av de två visas det äldsta först.

## Mätningar

En mätning är tiden mellan två ögonblick i en incident. **Tid till bekräftelse** är tiden från att en incident deklareras tills någon bekräftar den; **tid till lösning** löper från att den deklareras tills den är löst. Du konfigurerar en mätning en gång, och OneUptime räknar ut den för varje incident, även tidigare incidenter, och visar den i ett diagram, så att du kan se om ditt team blir snabbare.

Gå till **Incidenter → Inställningar → Fält och arbetsflöde → Mätningar** (`/dashboard/{projectId}/incidents/settings/measurements`) och välj **Skapa Incident Measurement**. Varje definition har ett **namn**, en **startpunkt** och en **slutpunkt**. Dess permanenta **nyckel** bildas från namnet medan du skriver det — "Time to Detect" får `time-to-detect` — så det finns inget att fylla i. För att välja en egen nyckel väljer du **Redigera** bredvid den innan du skapar mätningen.

```mermaid title="En mätning är tiden mellan två ögonblick"
flowchart TB
    declared["Incidenten deklareras"] -->|"Tid till bekräftelse"| acknowledged["Incidenten bekräftas"]
    declared -->|"Tid till lösning"| resolved["Incidenten löses"]
    resolved -->|"Tid till efteranalys"| postmortem["Efteranalysen publiceras"]
```

Larm och underhållshändelser har samma funktion, under **Larm → Inställningar → Mallar och fält → Mätningar** och **Schemalagt underhåll → Inställningar → Mätningar**. Allt nedan gäller för alla tre, var och en med sina egna ögonblick.

### Färdiga mätningar

Formuläret öppnas på **Vad vill du mäta?**. Välj en av de här, så fylls dess namn, beskrivning och båda ögonblick i: **Nästa** visar ögonblicken, och mätningen skapas från det sista steget.

| Var                       | Mätning                                   | Startar när                                       | Slutar när                             |
| ------------------------- | ----------------------------------------- | ------------------------------------------------- | -------------------------------------- |
| Incidenter                | **Tid till bekräftelse**                  | Incidenten deklareras                             | Incidenten bekräftas                   |
| Incidenter                | **Tid till bekräftelse efter utlarmning** | Någon larmas för första gången                   | Incidenten bekräftas                   |
| Incidenter                | **Tid till lösning**                      | Incidenten deklareras                             | Incidenten löses                       |
| Incidenter                | **Tid till efteranalys**                  | Incidenten löses                                  | Efteranalysen publiceras               |
| Larm                      | **Tid till bekräftelse**                  | Larmet skapas                                     | Larmet bekräftas                       |
| Larm                      | **Tid till bekräftelse efter utlarmning** | Någon larmas för första gången                   | Larmet bekräftas                       |
| Larm                      | **Tid till lösning**                      | Larmet skapas                                     | Larmet löses                           |
| Schemalagt underhåll      | **Startfördröjning**                      | Underhållet ska enligt planen starta              | Underhållet startar                    |
| Schemalagt underhåll      | **Överdrag**                              | Underhållet ska enligt planen sluta               | Underhållet slutar                     |
| Schemalagt underhåll      | **Underhållets varaktighet**              | Underhållet startar                               | Underhållet slutar                     |

Välj **Något annat** för att välja de två ögonblicken själv. Ett namn som du har skrivit behålls när du väljer en av de här.

### Välj de två ögonblicken

Det andra steget, **Start och slut**, har **Startar när** och **Slutar när**. Var och en listar med vanliga ord ögonblicken som en mätning kan starta eller sluta vid. En ny mätning startar när incidenten deklareras, så för det mesta väljer du bara var den slutar.

| Ögonblick                                         | När det inträffar                                                            | Lagrat i API:t som                                    |
| ------------------------------------------------- | ---------------------------------------------------------------------------- | ----------------------------------------------------- |
| **Incidenten deklareras**                         | När incidenten började i OneUptime: när den skapades, om inte någon satte en tidigare tidpunkt. | `Declared At` (`Timeline Start` är samma ögonblick) |
| **Någon larmas för första gången**               | När en jourpolicy eller en direkt utlarmning för första gången aviserar någon om incidenten — se nedan. | `First Paged At`                                      |
| **Incidenten bekräftas**                          | När den når ditt bekräftade tillstånd, eller något tillstånd efter det (en lösning direkt från början räknas också). | `State Role Entered`, roll `Acknowledged` |
| **Incidenten löses**                              | När den når ditt lösta tillstånd.                                            | `State Role Entered`, roll `Resolved`                 |
| **Efteranalysen publiceras**                      | När incidentens efteranalys publiceras.                                      | `Postmortem Posted At`                                |
| **Incidenten går in i ett tillstånd du väljer**   | Något av dina incidenttillstånd. Formuläret frågar sedan vilket.            | `State Entered`, med tillståndet                      |
| **Påverkan börjar**                               | När kunderna först påverkades — se nedan.                                    | `Impact Started At`                                   |
| **Incidenten går in i sitt första tillstånd**     | När den når tillståndet som nya incidenter börjar i, som Identified.         | `State Role Entered`, roll `Created`                  |
| **Incidenten skapas i OneUptime**                 | Oftast samma ögonblick som den deklareras.                                   | `Created At`                                          |

Larm börjar från **Larmet skapas** och har ingen efteranalys; schemalagt underhåll lägger till **Underhållet ska enligt planen starta** och **Underhållet ska enligt planen sluta**, det planerade fönstret, bredvid **Underhållet startar**, **Underhållet slutar** och **Underhållet slutförs**.

Att nå **bekräftad** eller **löst** följer det tillstånd som spelar den rollen, så det fortsätter att fungera om du byter namn på eller ersätter tillståndet. **Ett tillstånd du väljer** är bundet till det enda tillståndet.

### Fler fält

Några alternativ som de flesta mätningar aldrig ändrar är hopfällda under **Fler fält** i slutet av steget **Start och slut**, satta till standardvärdena som API:t också använder. Hopfällt nämner rubriken dem och visar de som har ändrats.

- **Om starten inträffar mer än en gång** och **Om slutet inträffar mer än en gång** visas för ett ögonblick som når ett tillstånd. En incident som öppnats igen kan nå samma tillstånd igen. **Använd första gången** är standard och stämmer överens med de inbyggda tiderna för incidenter; **Använd sista gången** följer en incident som öppnats igen till dess sista genomgång.
- **Visa varaktigheter i** är enheten som mätningens diagram använder. **Automatiskt** är standard: den registrerar sekunder, som diagrammen visar som sekunder, minuter, timmar eller dagar allteftersom talen växer. **Minuter**, **Timmar** eller **Dagar** håller ett diagram i en enhet. Varje punkt skrivs i den enhet som du väljer, och att ändra den skriver om mätningens punkter i den nya.
- **Diagramsammanfattning** är hur **Visa diagram** sammanfattar många incidenter: **Genomsnitt** som standard, eller **Median**, 90:e, 95:e eller 99:e percentilen, **Längsta** eller **Kortaste**.
- **Visa på incidentsidor** lägger mätningen på kortet **Mätningar** på varje incidents sida (se nedan). Den är påslagen som standard; stäng av den för en mätning som du bara vill ha i ett diagram. Larm och schemalagt underhåll kallar den **Visa på larmsidor** och **Visa på sidor för underhållshändelser**.

Att redigera en mätning lägger till ett reglage **Aktiverad**: stäng av det för att sluta mäta incidenter. Dess tal försvinner från diagrammen och från incidenternas sidor, även tidigare incidenters, tills du slår på det igen.

### Vad en mätning rapporterar

| Status             | Betydelse                                                                                 |
| ------------------ | ----------------------------------------------------------------------------------------- |
| **Recorded**       | Båda ögonblicken har inträffat. Varaktigheten finns på incidenten och i diagrammet.       |
| **Väntar**         | Ett ögonblick har inte inträffat än, men kan fortfarande göra det — incidenten är fortfarande öppen. |
| **Not Applicable** | Ett ögonblick kan aldrig inträffa — tillståndet hoppades över, eller tidpunkten registrerades aldrig. |
| **Invalid**        | Båda ögonblicken har inträffat, men slutet ligger före starten. Dina registrerade tider motsäger varandra. |

Bara värden **Recorded** blir punkter i diagrammet. Ett överhoppat ögonblick skriver ingenting i stället för en nolla, så det kan inte dra ett genomsnitt åt sitt håll.

**Invalid** är statusen som är värd att hålla ögonen på. Det är vad en mätning säger när tidslinjen som den räknades ut från är fel — till exempel ett slut 17 minuter före starten. Det syns medvetet mer än ett rimligt utseende tal som ingen ifrågasätter.

### På varje incidents sida

Varje incidents sida visar sina egna mätningar på ett kort **Mätningar**, direkt under **Incidentdetaljer**, i ordningen från listan på den här inställningssidan. Var och en säger vad den mäter — **Deklarerad → Bekräftad** — och vad den visar för den här incidenten:

| Den visar                             | När                                                                                                                              |
| ------------------------------------- | -------------------------------------------------------------------------------------------------------------------------------- |
| En varaktighet, som **4 minuter**     | Båda ögonblicken har inträffat (**Recorded**). Den anges i mätningens enhet: **Automatiskt** läses som sidans andra tider, **1 timme, 5 minuter**, och **Timmar** läses **1,5 timmar**. |
| **Har pågått i 12 minuter**           | Klockan har startat och slutet har inte inträffat än. Den räknar uppåt medan sidan är öppen.                                     |
| **Inte startad än**                   | Starten har inte inträffat än, eller är en tidpunkt som fortfarande ligger framåt, som en underhållshändelses schemalagda start.  |
| **Inte nådd**                         | Incidenten är löst, och ögonblicket som mätningen väntade på kom aldrig — en incident som löstes utan att bekräftas, eller utan att någon larmades. |
| **Inte mätt**                         | Ett ögonblick kan aldrig inträffa (**Not Applicable**), med orsaken, som ett överhoppat tillstånd.                               |
| **Slutar innan den börjar**           | De registrerade tiderna motsäger varandra (**Invalid**), med hur långt ifrån varandra de ligger.                                 |
| **Inte uträknad än**                  | OneUptime har inte räknat ut den för den här incidenten än, som precis efter att mätningen skapades.                             |

En mätning vars start eller slut du ändrar fortsätter att visa sitt gamla värde på varje incident tills OneUptime har räknat ut den igen, liksom dess diagram. Direkt efter en tillståndsändring från incidentens rubrik visar kortet de nya värdena så snart OneUptime har räknat ut dem, oftast direkt.

Larm och underhållshändelser har samma kort på sina sidor. För en underhållshändelse visas **Inte nådd** när händelsen har avslutats: när den är i det avslutade eller det slutförda tillståndet, eller i ett eget tillstånd efter det avslutade tillståndet. Dess ögonblick följer samma platser: **Underhållet startar**, **Underhållet slutar** och **Underhållet slutförs** är flyttarna till ett tillstånd där händelsen pågår, är över eller är slutförd från ett där den inte var det — så en händelse som slutförs direkt från det pågående tillståndet slutar där, en händelse som flyttas från det avslutade tillståndet direkt till ett eget tillstånd efter det slutförda tillståndet slutförs där, och att gå vidare från det slutförda tillståndet till ett sådant tillstånd slutför ingenting igen. Se [Underhållshändelser](/docs/status-pages/subscribers#underhållshändelser). Kortet utelämnas när ingen aktiverad mätning har **Visa på incidentsidor** påslaget, och för någon som inte får läsa mätningar.

### Påverkan började, och varför det är tomt

**Påverkan började** är ett fält på incidenten och på larmet. Det är tomt som standard och OneUptime fyller aldrig i det. Det registreras av ett incidentformulär som frågar när påverkan började (se [Formulär](/docs/forms/index)), eller via API:t. Tills det har registrerats har en mätning som börjar eller slutar vid **Påverkan börjar** inget tal för den incidenten.

Det är just poängen. `Declared At` registrerar när OneUptime fick veta det, vilket för en incident som utlöses av en monitor är när kriterierna bearbetades — inte när påverkan började. Om "Time to Detect" som standard lät starten vara samma tidpunkt som slutet använder, skulle varje incident rapportera noll och diagrammet skulle säga "vi upptäcker direkt". Ett tomt fält och en mätning **Not Applicable** säger det som är sant: ingen har registrerat när det här började.

### Tid till bekräftelse efter utlarmning

**Tid till bekräftelse** räknas från att incidenten deklareras, så en incident som ingen larmas om förrän på morgonen visar timmar av väntan som ingen som hade jour såg. **Tid till bekräftelse efter utlarmning** räknas i stället från **Någon larmas för första gången**: första gången en jourpolicy eller en direkt utlarmning aviserade någon om incidenten. Den slutar när incidenten bekräftas, enligt samma regel som tid till bekräftelse.

OneUptime registrerar det ögonblicket på incidenten, och på larmet, som `First Paged At`, en gång, och flyttar det aldrig. Bara en utlarmning som verkligen gick ut räknas: i **Tidslinje för körningen** för en jourpolicy eller en direkt utlarmning, en person vars utlarmning skickades, bekräftades eller eskalerades. Ett steg med statusen **Hoppade över** eller som slutade med **Fel** räknas inte, och inte heller en policy som startade men inte larmade någon, till exempel en med ett schema där ingen hade jour. Incidenter som larmades innan `First Paged At` fanns får sitt värde från körningarna av sina jourpolicyer.

En incident som ingen larmades om har inget värde: **Inte startad än** medan den är öppen, och **Inte nådd** när den är löst. Diagrammet kan delas upp efter allvarlighetsgrad, så att du ser hur snabbt varje allvarlighetsgrad besvaras när någon väl har larmats. Incidentens sida visar det också: under tillståndet som bekräftade den lägger rubriken till hur lång tid efter den första utlarmningen det var, till exempel **4 minuter efter utlarmning**. Mätvärdet för tid till bekräftelse och MTTA i sammanfattningarna i Slack och Microsoft Teams räknas fortfarande från när incidenten deklarerades.

### Rätta en felaktig tidsstämpel

Varje mätning räknas ut från grunden igen varje gång datan under den ändras — en post i tillståndstidslinjen som skapas, redigeras eller tas bort, `Impact Started At`, `Declared At` eller `Postmortem Posted At` som rättas på incidenten, eller dess första utlarmning som går ut. Inget lappas stegvis, så det finns inget inaktuellt värde att laga.

Fältet **Börjar den** på en post i tillståndstidslinjen kan redigeras. Bekräftades en incident klockan 09:12 men posten säger 09:29, rätta posten, så flyttar sig varje mätning som är härledd från den. Posten före slutar då vid den nya tiden, som måste ligga mellan början på posten före och början på posten efter.

### Diagram, API och Terraform

Välj **Visa diagram** på en mätning för att öppna dess diagram i mätvärdesutforskaren, över den senaste månaden, sammanfattat på dess sätt. Varje aktiverad mätning skriver ett mätvärde som heter `oneuptime.incident.measurement.<key>`, som du också kan lägga till på vilken instrumentpanel som helst. Larm använder `oneuptime.alert.measurement.<key>` och schemalagt underhåll använder `oneuptime.scheduled-maintenance.measurement.<key>`. Listans kolumn **Nyckel**, dold som standard, visar varje mätnings nyckel.

Definitionerna är vanliga API-resurser, så Terraform-providern hanterar dem som `oneuptime_incident_measurement`, `oneuptime_alert_measurement` och `oneuptime_scheduled_maintenance_measurement`. Beräknade värden är skrivskyddade och visas som datakällor. Utelämnade tar alternativen under **Fler fält** samma standardvärden som i instrumentpanelen: `unit` är `seconds` (eller `minutes`, `hours`, `days`), `aggregation_type` är `Avg` (eller `P50`, `P90`, `P95`, `P99`, `Max`, `Min`), och `start_state_occurrence` och `end_state_occurrence` är `First` (eller `Last`). `show_on_incident_view` (`show_on_alert_view`, `show_on_scheduled_maintenance_view`) är `true`.

**Nyckeln** är permanent eftersom den är en del av mätvärdets namn — att ändra den skulle lämna serien föräldralös. Byt namn på mätningen fritt; nyckeln står kvar.

Via API:t och i Terraform kan nyckeln också utelämnas: den bildas från namnet, med `-2`, `-3` och så vidare tillagt när en annan mätning i projektet redan har den. En nyckel som du skickar behålls som du skrev den. Den måste bestå av gemener, siffror och bindestreck, börja med en bokstav eller en siffra, vara högst 50 tecken lång, och ingen annan mätning i projektet får ha den.

### Byta från en annan incidentplattform

Kommer du från ett verktyg med deklarativa definitioner av mätningar går de att föra över direkt:

| Deras mätning           | Konfigurera den här som                                                                             |
| ----------------------- | --------------------------------------------------------------------------------------------------- |
| Time to Detect          | **Något annat**: **Påverkan börjar** → **Incidenten deklareras**                                    |
| Time to Acknowledge     | Den färdiga **Tid till bekräftelse**                                                                |
| Time to Mitigate        | **Något annat**: **Incidenten deklareras** → **Incidenten går in i ett tillstånd du väljer**, ett tillstånd **Mitigated** som du lägger till mellan Bekräftad och Löst |
| Time to Resolve         | Den färdiga **Tid till lösning**                                                                    |

Time to Mitigate behöver ett tillstånd som inte finns som standard. Lägg till det under **Incidenter → Inställningar → Statusar och allvarlighetsgrad → Incidentstatus** — ett nytt tillstånd läggs till precis ovanför det lösta tillståndet, och du kan dra det var som helst mellan de andra.

> [!NOTE]
> **En sak att veta om historiken.** En mätning som du skapar i dag räknas också ut för tidigare incidenter, i bakgrunden: värdet på varje incident och dess punkt i diagrammet. Att ändra var en mätning startar eller slutar, eller dess enhet, räknar ut den igen för varje incident. Vill du behålla de gamla talen skapar du en ny mätning i stället.

## Incidentroller

Incidentroller är de namngivna uppgifterna som du tilldelar personer under en insats. Definiera dem under **Incidenter → Inställningar → Fält och arbetsflöde → Incidentroller** (`/dashboard/{projectId}/incidents/settings/roles`). Tabellen listar varje rolls namn och beskrivning.

Ett nytt projekt börjar med en roll, **Incidentansvarig**, personen som leder insatsen. OneUptime fyller i den åt dig: deklarerar du en incident från instrumentpanelen utan att välja någon till rollen blir du dess Incidentansvarig, och en incident som fortfarande saknar en får den första personen som ändrar dess tillstånd, om inte den personen redan har en annan roll på den. Incidentansvarig kan byta namn men inte tas bort, och innehas alltid av en person. Dess **Ta bort** är låst och säger varför.

Lägg till de andra rollerna som ditt team använder, som Responder, Communications Lead eller Scribe, med **Skapa Incidentroll**. Formuläret är en sida: ett namn och en beskrivning, och sedan **Fler fält**, hopfällt, med **Tillåt flera användare**, rollens ikon och dess färg. En ny rolls färg är redan vald, en som rollerna i listan inte använder än, och ikonen är valfri, så du öppnar bara **Fler fält** för att ändra dem. En roll innehas av en person per incident om du inte slår på **Tillåt flera användare**. Så länge någon har den nekas en person till, även via API:et och i ett arbetsflöde, med namnet på den som har den: lämna i stället över den med **Tilldela på nytt**. Projekt som skapades av tidigare versioner av OneUptime började också med Responder, Communications Lead och Observer. De behåller dem tills du tar bort dem. På OneUptime Cloud krävs planen **Growth** eller högre för att lägga till eller ändra en roll.

Roller är bara definitioner. Du tilldelar personer till dem per incident — deklarationsguiden frågar i sitt steg **Jour och roller**, med ett fält **Tilldela incidentroller**, och varje incident har en sida **Roller** i sin sidomeny. En monitors kriterier och en grupperingsregel för incidenter kan välja personer till dem i förväg. Vart och ett av de formulären frågar med samma kort, ett per roll: en roll med märket **Primär** är Incidentansvarig eller en annan primär roll, och en roll för en person tar bort sin väljare när den har en. På en incidents kort **Roller** erbjuder en roll för flera personer **Add More**. **Tilldela på nytt** lämnar över en roll från den som har den till någon annan i ett steg och kräver behörighet att ändra incidentens roller (**Edit Incident Member** i en anpassad roll); **Ta bort** tar bort någon från en roll och kräver **Delete Incident Member**. På en incident som din behörighet inte når, eftersom den är begränsad till vissa etiketter eller till de incidenter du äger, är de låsta och säger varför.

### Arkivera en roll

Arkivera en roll som ditt team inte längre använder från radens meny **⋯**, i stället för att ta bort den. De som har den på en incident behåller den, men ingen kan få den igen: Rollväljarna utelämnar den eller visar den bara med de personer som har den, och API:et avvisar den. Den primära rollen, och alla roller som inte kan tas bort, kan inte arkiveras. Arkiverade roller listas för sig, i det hopfällda avsnittet **Arkiverade incidentroller**, där **Avarkivera** återställer en.

## Nummerprefix

Varje incident får ett nummer från en räknare per projekt. Utan prefix visas det som `#42`; med ett visas det som `INC-42`. Säger ditt team "INC-42" högt, låt produkten säga samma sak. Nya projekt börjar med `INC-` för incidenter och `IE-` för incidentepisoder.

Gå till **Incidenter → Inställningar → Numrering** (`/dashboard/{projectId}/incidents/settings/numbering`). Kortet **Nummerprefix** har en rad för **Incidenter** och en för **Incidentepisoder**. Var och en visar sitt prefix och ett exempel på numret som det bildar: `INC-`, och sedan **Exempel:** `INC-42`. Ett projekt utan prefix visar **Inget prefix** och `#42`.

:::steps
1. Klicka på **Uppdatera**. Dialogen **Redigera nummerprefix** öppnas, med två fält: **Prefix för incidentnummer** (platshållare `INC-`) och **Nummerprefix för incidentepisoder** (platshållare `IE-`).
2. Skriv prefixet. Under varje fält visar **Förhandsvisning:** numret medan du skriver, så att du ser `OPS-42` innan du sparar `OPS-`. Lämna ett fält tomt för att gå tillbaka till `#`.
3. Klicka på **Spara ändringar**. Incidenter och episoder som skapas från och med nu får det nya prefixet.
:::

Ett prefix:

- har upp till 20 tecken;
- använder bokstäver (från vilket alfabet som helst), siffror och `-` `_` `.` `/` `:` `#` — inga blanksteg, och inget som Markdown, Slack eller HTML skulle läsa som formatering;
- slutar inte med en siffra, som skulle flyta ihop med numret: `SEV1` skulle göra incident 42 till `SEV142`.

Dialogen säger vad som är fel innan du sparar, och API:t avvisar samma prefix. Blanksteg runt ett prefix tas bort.

**Vad ett nytt prefix ändrar.** Bara incidenter och episoder som skapas efter att du har sparat får det nya prefixet. Varje befintlig behåller numret som den fick: värdet med prefix lagras på incidenten som `incidentNumberWithPrefix`, vilket är det som listan över incidenter, incidentens rubrik, aviseringar och namnen på incidentens Slack- och Microsoft Teams-kanaler använder. Räknaren fortsätter: var den senaste incidenten `INC-41` och byter du till `OPS-`, är nästa `OPS-42`.

Projektägare, Projektadministratörer och alla med **Edit Project** kan ändra prefixen. Alla andra ser dem med knappen **Uppdatera** låst.

Larm och underhållshändelser har samma sida: **Larm → Inställningar → Numrering** för numren på larm och larmepisoder (`ALT-` och `AE-` i nya projekt), och **Schemalagt underhåll → Inställningar → Numrering** för numren på händelser (`SM-`). I alla tre fungerar sidans gamla adresser fortfarande och öppnar **Numrering**: **Fler inställningar** (`…/settings/more`) och **Nummerprefix** (`…/settings/number-prefix`).

## Nästa nummer

Varje ny incident får numret efter det högsta som använts hittills, och varje ny episod också: `INC-1`, `INC-2`, `INC-3` från ett projekts första. Byter du från ett annat verktyg? Låt numren i OneUptime börja efter verktygets sista, så att ett nummer aldrig betyder två olika incidenter: ett team vars sista incident i det gamla verktyget var `INC-2345` sätter nästa nummer till `2346`, eller till `10000` för att direkt skilja sina incidenter i OneUptime från de gamla.

Kortet **Nästa nummer**, under **Nummerprefix** på samma sida, har en rad för **Incidenter** och en för **Incidentepisoder**. Varje rad visar numret som nästa får, med prefix, och sedan **Högsta hittills:** och det högsta använda numret, eller **Inget använt ännu**.

:::steps
1. Klicka på **Uppdatera** på kortet **Nästa nummer**. Dialogen **Redigera nästa nummer** öppnas med **Nästa incidentnummer** och **Nästa nummer för incidentepisod**, vart och ett ifyllt med numret som kommer härnäst och med vad det måste vara högre än.
2. Skriv numret som nästa ska få. Under varje fält visar **Förhandsvisning:** det med prefix, så att du ser `INC-10000` innan du sparar `10000`.
3. Klicka på **Spara ändringar**. Nästa incident får det numret, och de som följer räknar vidare därifrån: `INC-10000`, `INC-10001`.
:::

Nästa nummer:

- är ett heltal från 1 till 1 000 000 000;
- måste vara högre än det högsta nummer som använts hittills – raderade incidenter räknas också – så att ett nummer aldrig används två gånger;
- kan sänkas igen så länge ingen incident har använt det: ett skrivfel som `100000` i stället för `10000` rättas genom att spara `10000`.

Dialogen säger vad som är fel innan du sparar, och bara de nummer du har ändrat sparas. Servern kontrollerar samma regler, och om en incident tog numret medan dialogen var öppen säger den det, och dialogen visar det nya högsta numret.

**Vad ett nytt nästa nummer ändrar.** Befintliga incidenter och episoder behåller sina nummer. Servern delar ut varje nummer i ett enda steg när posten skapas, så incidenter som deklareras i samma ögonblick – av en monitor, ett arbetsflöde och en person – får var sitt nummer, även medan någon ändrar nästa nummer. I API:t och i Terraform är nästa nummer där numren börjar: projektets `incidentNumbersStartAt` och `incidentEpisodeNumbersStartAt` (`incident_numbers_start_at` och `incident_episode_numbers_start_at` i Terraform). Ett värde på eller under det högsta använda numret avvisas, och värdet som redan är satt, skickat igen, godtas, så att en Terraform-apply fortfarande lyckas när incidenter har passerat det.

Projektägare, Projektadministratörer och alla med **Edit Project** kan ändra nästa nummer, precis som prefixen. Alla andra ser dem med knappen **Uppdatera** låst.

Larm och underhållshändelser har samma kort på sina sidor **Numrering**: **Nästa larmnummer** och **Nästa nummer för larmepisod**, samt **Nästa nummer för schemalagt underhåll**. [Importera från ett annat verktyg](/docs/moving-to-oneuptime/incident-io) tar med din konfiguration, inte dina tidigare incidenter, och lämnar därför numren som de är: ställ in nästa nummer innan den första incidenten deklareras i OneUptime.

## Reglage för länkade larm

Att länka larm till en incident ändrar aldrig i sig deras tillstånd. Tre projektreglage, på kortet **Länkade larm** under **Incidenter → Inställningar → Fält och arbetsflöde → Länkade larm** (`/dashboard/{projectId}/incidents/settings/linked-alerts`), håller incidenten och dess länkade larm i takt: de två första låter incidenten ta med sig sina länkade larm, och det tredje låter larmen lösa incidenten:

- **Bekräfta länkade larm när incidenten bekräftas** — att bekräfta incidenten bekräftar varje länkat larm som inte har bekräftats än, vilket stoppar jourens eskaleringar för de larmen.
- **Lös länkade larm när incidenten löses** — att lösa incidenten löser varje länkat larm som inte har lösts än, förutom ett larm som fortfarande är länkat till en annan incident som inte är löst.
- **Lös incidenten när alla länkade larm har lösts** — att lösa det sista olösta larmet som är länkat till en öppen incident löser också incidenten. Ett larm som är länkat till flera incidenter löser var och en av dem vars övriga länkade larm redan är lösta.

De två första är påslagna i nya projekt; ett projekt som skapades innan de var påslagna som standard behåller inställningen som det hade. Det tredje är avstängt tills du slår på det, eftersom att lösa en incident kan uppdatera dess statussidor och meddela deras prenumeranter. Vart och ett är ett reglage som sparas så snart du slår om det. Bara Projektägare och Projektadministratörer kan ändra dem; för alla andra är reglagen låsta och säger vilken behörighet de kräver. Tillstånd jämförs efter sin ordning, så egna tillstånd räknas; larm går aldrig bakåt, att öppna en incident igen öppnar inte dess larm igen, och ett larm som länkas till en incident som redan är bekräftad eller löst bringas i takt medan det länkas. Att slå på ett av de två första överlåter de länkade larmens tillstånd till incidenten: den som kan ändra en incidents tillstånd, eller länka ett larm till en incident som redan är bekräftad eller löst, flyttar också larmen, utan att behöva behörighet att redigera larm. Att slå på det tredje överlåter lösningen av incidenten till dess larm: den som löser det sista av dem löser incidenten, utan att behöva behörighet att ändra den. [Länkade larm](/docs/incidents/linked-alerts) har de fullständiga reglerna, även varför det att lösa ett larm vars monitor fortfarande fallerar får monitorn att öppna ett nytt.

## Medlemskap i episoder

En incident kan finnas i flera episoder samtidigt. **Incidenter → Inställningar → Fält och arbetsflöde → Medlemskap i episoder** (`/dashboard/{projectId}/incidents/settings/episode-membership`) har ett reglage, **En incident kan bara ingå i en episod**: så länge det är påslaget läggs en incident som finns i en episod inte till i någon annan, varken från instrumentpanelen eller via API:t, ett arbetsflöde eller en grupperingsregel, förrän den har tagits ut ur den episoden. Det är avslaget tills du slår på det, och sparas så snart du slår om det. Bara Projektägare och Projektadministratörer kan ändra det; för alla andra är reglaget låst och säger vilken behörighet det kräver. Att slå på det tar inte ut någon incident ur en episod. [En episod per incident](/docs/incidents/episodes#en-episod-per-incident) beskriver vad varje sätt att lägga till gör så länge det är påslaget.

## Jourpolicy

Att välja en jourpolicy när en incident deklareras är valfritt som standard. **Incidenter → Inställningar → Fält och arbetsflöde → Jourpolicy** (`/dashboard/{projectId}/incidents/settings/on-call-policy`) har en brytare, **Kräv en jourpolicy vid rapportering av en incident**: när den är på måste alla som deklarerar en öppen incident för hand — i instrumentpanelen, Slack eller Microsoft Teams — välja minst en jourpolicy, eller använda en incidentmall som redan anger en. Den är av tills du slår på den och sparas direkt. Endast Projektägare och Projektadministratörer kan ändra den; för övriga är den låst och visar vilken behörighet som krävs. För att slå på den krävs minst en aktiv jourpolicy i projektet, och så länge den är på kan den sista aktiva policyn inte tas bort eller arkiveras. Att registrera en incident som redan börjar som bekräftad eller löst lämnar jourpolicy valfri, och incidenter som öppnas av monitorer, regler, arbetsflöden, formulär eller API:et påverkas inte. Medan den är på har **Starta manuellt rapporterade incidenter som bekräftade** ingen effekt eftersom varje öppen incident som deklareras för hand söker en jourpolicy. Via API:et är brytaren projektets `requireOnCallPolicyWhenDeclaringIncident`.

## Datalagring

Lösta incidenter finns kvar tills någon tar bort dem, var och en med sin tillståndstidslinje, sina anteckningar, sitt flöde och sina aviseringsloggar, så databasen i ett aktivt projekt fortsätter att växa. **Incidenter → Inställningar → Datalagring** (`/dashboard/{projectId}/incidents/settings/data-retention`) tar bort dem när de har varit lösta tillräckligt länge. Kortet **Lösta incidenter** frågar efter **Ta bort efter**: **Aldrig**, som varje projekt börjar med, eller en tid från 30 dagar till 3 år. Valet sparas direkt, och en tid som tar bort mer än tidigare ber först om bekräftelse med **Ta bort gamla incidenter**. Frågan säger hur många incidenter som försvinner nu, till exempel **Det här tar bort 4 512 incidenter nu.** eller **Inget är gammalt nog att tas bort ännu.**; vid fler än 10 000 säger den att ändringen tar bort fler än så.

Varje timme tas varje incident som har varit löst längre än så bort, med allt som hör till den: tillståndstidslinje, anteckningar, flöde, ägare, aviseringsloggar och jourkörningar, och filerna som är bifogade till dess anteckningar och dess efteranalys. En fil finns kvar så länge något annat fortfarande använder den, till exempel en anteckning i en annan incident. När du själv tar bort en incident följer de filerna med på samma sätt. Tiden räknas från incidentens senaste tillståndsändring, så en incident som var öppen i ett år och löstes förra veckan finns kvar hela tiden. En episod tas bort när den har varit löst lika länge och ingen av dess incidenter finns kvar. Statussidor slutar visa borttagna incidenter, inget som tagits bort kan återställas, och incidentnummer delas aldrig ut igen. Ett projekt med flera års lösta incidenter har kommit ikapp efter några körningar, en i timmen.

Oavsett hur länge sedan den löstes finns en incident kvar:

- så länge den inte är löst;
- så länge **Behåll incidenter med en slutförd efteranalys** är påslaget och dess efteranalys har en av statusarna i **Efteranalysstatusar som behåller en incident**: **Slutförd**, om du inte väljer andra. Lägg till dina egna statusar som betyder att en efteranalys är skriven, till exempel en status som heter **Publicerad**; **Behövs inte** behåller ingenting om du inte lägger till den. Reglaget finns på samma kort, är påslaget som standard och ber om bekräftelse innan det slås av, precis som när du tar bort en status ur listan. Så länge det är påslaget finns även en episod med en skriven efteranalys kvar;
- så länge den ingår i en episod som fortfarande är öppen, eller som löstes för kortare tid sedan än den valda tiden.

Bara Projektägare och Projektadministratörer kan ändra de här inställningarna. I API:t är de projektets `incidentRetentionInDays`, `0` för **Aldrig**, `keepIncidentsWithCompletedPostmortem` och `keepIncidentsInPostmortemStatusIds`, ID:na för de efteranalysstatusar som behåller en incident, tom för statusen **Slutförd**. Larm har en egen inställning: se [Larmregler och inställningar](/docs/alerts/settings#datalagring).

### En gräns för hela servern

På en självhostad server kan en huvudadministratör hålla alla projekt inom en gräns under **Administratörspanel → Inställningar → Server → Databevarande**. Där frågar korten **Lösta incidenter** och **Lösta larm** vart och ett efter **Behåll i högst**, den längsta tid som något projekt behåller dem, projekt som är inställda på **Aldrig** inräknade, och **Nya projekt tar bort efter**, där ett nytt projekt börjar. De börjar på **Ingen gräns** och **Aldrig**, så ingenting ändras förrän en huvudadministratör väljer något, och när en gräns sätts säger den först hur många projekt den berör. Under en gräns visar ett projekts **Ta bort efter** den tid som projektet faktiskt behåller incidenter, med **Aldrig** och de längre tiderna låsta och en rad som **Din server behåller lösta incidenter i högst 1 år.** Projektets egen inställning sparas, så när gränsen tas bort får projektet tillbaka den. Så länge ett projekt behåller incidenter med en slutförd efteranalys finns de kvar även under gränsen.

> [!NOTE]
> På en egen installation återanvänder PostgreSQL utrymmet som borttagna rader lämnar, men lämnar inte tillbaka det till disken. För att krympa databasen efter en stor första rensning kör du `VACUUM FULL` på de största tabellerna i ett underhållsfönster, eftersom det låser varje tabell medan det skriver om den, eller använder `pg_repack`, som inte gör det.

## Regler som körs när en incident skapas

**Incidenter → Regler** innehåller åtta regelmotorer, och **Incidenter → AI → Inställningar** en till, under **Fler inställningar**: **AI-regler**. De gör alla samma jobb — tittar på en incident i samma ögonblick som den skapas och agerar om den matchar — men de skiljer sig åt i vad de gör och i hur flera matchande regler avgörs. En andra tabell där under **Fler inställningar**, **Postmortem-regler**, tittar i stället på en incident när den löses: vilka lösta incidenter OneUptime AI skriver ett utkast till efteranalys för, och vilka mallar utkastet får följa. Se [Efteranalyser](/docs/incidents/postmortems#välj-vilka-incidenter-som-får-ett-utkast-och-dess-mall).

```mermaid title="Reglerna som en ny incident passerar, i ordning"
flowchart TB
    created["Incident skapad"] --> privacy["Sekretessregler: privat eller inte"]
    privacy --> owner["Ägarregler: lägg till ägare"]
    owner --> label["Etikettregler: lägg till etiketter"]
    label --> oncall["Jourregler: lägg till policyer"]
    oncall --> runbook["Runbook-regler: starta runbooks"]
    runbook --> execute["Jourpolicyer körs"]
```

Grupperings-, SLA-, påminnelse- och AI-regler verkar också på den nya incidenten, var och en för sig: se varje regel nedan.

- **Grupperingsregler** — grupperar relaterade incidenter i episoder. Reglerna utvärderas från toppen av listan och nedåt; dra en regel för att ändra dess plats. Beskrivs utförligt nedan.
- **Jourregler** — kör jourpolicyer för matchande incidenter. Beskrivs utförligt nedan.
- **Ägarregler** — tilldelar ägare automatiskt.
- **Runbook-regler** — startar ett [runbook](/docs/runbooks/index) när en incident matchar.
- **AI-regler**, under **AI** → **Inställningar** — vilka nya incidenter som OneUptime AI utreder och, medan **Åtgärda nya incidenter automatiskt** är påslaget, vilka den åtgärdar, och hur: med eller utan att fråga först, och de runbooks som OneUptime AI får köra. Utan någon regel utreds varje ny incident, och den åtgärdas medan åtgärdandet är påslaget. En regel kan också låta OneUptime AI vänta och bara utreda incidenterna som fortfarande är öppna efter så många minuter. Står en AI-utredning i kö för incidenten börjar åtgärdandet när den är klar, med dess analys till hands. Se [AI SRE](/docs/ai/ai-sre).
- **Sekretessregler** — avgör om en matchande incident är privat.
- **Etikettregler** — sätter etiketter automatiskt.
- **SLA-regler** — följer svars- och lösningstider. Reglerna utvärderas från toppen av listan och nedåt; dra en regel för att ändra dess plats.
- **Påminnelseregler** — påminner regelbundet en incidents ägare medan den fortfarande är öppen. Reglerna utvärderas från toppen av listan och nedåt och den första matchande regeln vinner; dra en regel för att ändra dess plats. En incidents regel matchas igen, och väntan till dess nästa påminnelse börjar om, när dess allvarlighetsgrad eller etiketter ändras eller dess reglage **Skicka påminnelser** slås om. Att spara den allvarlighetsgrad och de etiketter som den redan har — varje sparning av kortet **Incidentdetaljer** skickar dem — lämnar dess nästa påminnelse där den var. Larm fungerar på samma sätt.

> [!IMPORTANT]
> **Ordningens betydelse är inte enhetlig.** Grupperingsregler, SLA-regler och Reminder Rules utvärderas i ordning, och deras listor ordnas genom att dra: en ny regel läggs till sist. Jourregler gör inte det — varje matchande regel utlöses. Anta inte att en modell gäller för alla nio.

Sidorna **Jourregler**, **Ägarregler**, **Etikettregler** och **Sekretessregler** har flikar — en flik **Incidentregler** och en flik **Episodregler**, var och en med sin egen tabell. Konfigurera fliken **Incidentregler** om du inte specifikt menar episoder. **Grupperingsregler**, **Runbook-regler**, **AI-regler**, **SLA-regler** och **Påminnelseregler** är enkla tabeller.

Ägar-, etikett- och sekretessregler verkar bara på incidenter och episoder som skapas efter att regeln finns. För att tillämpa en av dem på incidenter som redan finns använder du **Kör nu** på regelns rad, på dess egen sida eller från tabellens massåtgärder — se [Köra regler på befintliga resurser](/docs/configuration/run-rules-now). Jour-, runbook-, AI-, grupperings-, SLA- och påminnelseregler kan inte köras mot befintliga incidenter.

**En ny regel börjar påslagen.** Att skapa en regel frågar inte om den ska vara aktiverad: den börjar aktiverad, precis som en som skapas via API:t eller Terraform, och varje annat reglage på formuläret börjar som API:t skulle lagra det — **Avisera ägare** på en ägarregel är påslaget, till exempel. För att pausa en regel utan att ta bort den stänger du av **Aktiverad** på dess redigeringsformulär; listan visar ett grönt märke **Aktiverad** eller ett grått märke **Inaktiverad** för varje regel. Grupperingsregler är undantaget: deras skapandeformulär visar reglaget **Aktiverad**, redan påslaget.

**En regel nämner bara ditt projekts poster.** Monitorerna, etiketterna, allvarlighetsgraderna, jourpolicyerna, rollerna och teamen som en regel väljer är ditt projekts, och personerna är dess medlemmar — formulärets väljare erbjuder inget annat. Regler som sparas via API:t, Terraform eller ett arbetsflöde hålls till samma sak: en regel som nämner en post från ett annat projekt, en post som inte finns, eller någon som inte är medlem i projektet, avvisas, och felet nämner fältet och ID:t. Att redigera en regel kontrollerar bara det som redigeringen lägger till, så en regel som nämner någon som sedan har lämnat projektet kan fortfarande sparas. När en regel körs lägger den bara till ditt projekts egna team som ägare och larmar bara ditt projekts egna jourpolicyer.

### När posterna som en regel är begränsad till tas bort

En regel som är begränsad till vissa poster börjar aldrig gälla för alla poster för att de posterna tas bort. När den sista posten i en av dess listor tas bort, som dess enda monitor, allvarlighetsgrad eller etikett, eller den enda runbook, det enda kodförråd eller den enda MCP-server som en AI-regel får använda, stänger OneUptime av regeln i samma borttagning, oavsett vem eller vad som tar bort. En regel som behåller en annan post i listan behåller sin begränsning, en regel som avsiktligt sparats med en tom lista lämnas som den är, och ett villkor som nämner en borttagen post slutar helt enkelt att matcha den.

Regelns rad visar då **Begränsad till borttagna poster** bredvid dess status: vilken lista som förlorade vilka poster, och när. Dess redigeringsformulär säger samma sak ovanför det den gäller, och granskningsloggen registrerar ändringen som gjord av den som tog bort posterna. För att använda regeln igen redigerar du den för att välja vad den gäller och slår sedan på den. Att slå på den som den är, från listan eller via API:t, avvisas så länge listan är tom; skicka via API:t listan i samma uppdatering, tom om regeln ska gälla för alla poster.

En regel som en borttagning tömde innan OneUptime stängde av sådana regler lämnas som den är: inget skiljer den från en regel som avsiktligt sparats tom. Undantaget är en regel vars lista fortfarande innehåller poster som alla är borttagna; uppgraderingen stänger av den och märker den på samma sätt. Om du har tagit bort monitorer, etiketter eller allvarlighetsgrader som regler var begränsade till, gå igenom de regler som gäller för alla poster.

## Etikett- och ägarregler för incidenter

**Incidenter → Regler → Etikettregler** sätter etiketter på nya incidenter som matchar, och **Ägarregler** lägger till användare och team som ägare till dem. **Larm → Regler** och **Schemalagt underhåll → Regler** har samma två sidor och fungerar på samma sätt. Att skapa en regel tar två steg: **Matcha**, villkoren som en incident måste uppfylla, och sedan **Etiketter** (eller **Ägare**), det som regeln lägger till. Dess **Namn** fylls i utifrån det du väljer tills du skriver ett eget namn, och den valfria **Beskrivning** (och en ägarregels **Avisera ägare**) väntar under **Fler fält**. Etikett-, ägar- och sekretessregler kan också matcha på **Monitortyp**: en incident matchar när en av dess monitorer är av den typen.

**En regel kan ärva.** Under **Etiketter att lägga till** (eller **Ägare**) innehåller det hopfällda avsnittet **Ärv etiketter** (eller **Ärv ägare**) sex reglage som också för vidare etiketterna (eller ägarna) från incidentens monitorer, värdar, Kubernetes-kluster, Docker-värdar, Podman-värdar och tjänster. En regel som ärver kan lämna **Etiketter att lägga till** tomt, och får då namn efter det som den ärver från (_Ärv etiketter från: monitorer, värdar_); en ny regel som varken nämner eller ärver något kan inte sparas — varken från formuläret, API:t eller Terraform. Episodregler, på fliken **Episodregler**, har inga reglage för att ärva. På en ägarregel för incidenter eller larm slutar **Ärv ägare** med **Skaparens team**: av teamen som står där blir varje team som den som deklarerar incidenten eller skapar larmet är med i också ägare.

Även en ägarregel för incidenter kan tillhöra team: **Ansvariga team** under **Fler fält** anger vem som får redigera eller ta bort regeln – bara medlemmarna i de teamen och Projektadministratörer – inte vem regeln gör till ägare. Se [Regler som tillhör team](/docs/permissions/index#regler-som-tillhör-team).

**Äldre regler som inte lägger till något** — sparade innan OneUptime frågade vad de lägger till — kan fortfarande byta namn, stängas av eller tas bort, och listan markerar var och en med **Lägger inte till något**. [Etikett- och ägarregler](/docs/configuration/label-and-owner-rules) går igenom formuläret steg för steg.

## Grupperingsregler för incidenter

**Incidenter → Regler → Grupperingsregler** (`/dashboard/{projectId}/incidents/settings/grouping-rules`) samlar relaterade incidenter i en episod. När en databas går ner och 20 monitorer öppnar incidenter inom fem minuter kan en regel lägga alla 20 i en episod som ditt team bekräftar och löser tillsammans. **Larm → Regler → Grupperingsregler** gör samma sak för larm.

**Börja från en mall.** Ett projekt utan grupperingsregler ser sju färdiga regler i stället för den tomma listan; när det finns regler öppnar **Skapa från mall** på kortet samma sju. **Lägg till regel** sparar en med ett enda klick — aktiverad, sist i listan och gällande för varje ny incident. Redigera den sedan som vilken annan regel som helst.

| Mall                                                 | Grupperar                                                  | Tidsfönster |
| ---------------------------------------------------- | ---------------------------------------------------------- | ----------- |
| **Gruppera incidenter från samma monitor**        | En episod per monitor                                      | 30 minuter  |
| **Gruppera incidenter på samma påverkade resurs** | En episod per påverkad resurs, även från olika monitorer | 30 minuter  |
| **Gruppera incidenter som sker samtidigt**           | En gemensam episod, oavsett monitor                        | 10 minuter  |
| **Gruppera incidenter i anslutna tjänster** | En episod för tjänster som anropar varandra på tjänstekartan | 30 minuter  |
| **Gruppera incidenter efter allvarlighetsgrad**      | En episod per allvarlighetsgrad                            | 30 minuter  |
| **Gruppera upprepningar av samma incident**          | En episod per incidenttitel, siffror och versaler ignoreras | 1 timme    |
| **Samla fladdrande incidenter** | En episod per monitor med 10 minuters lösningsfördröjning och 30 minuters återöppningsfönster | 30 minuter |

**Eller svara på två frågor.** **Skapa anpassad regel**, eller kortets skapandeknapp, öppnar ett formulär som redan börjar som en fungerande regel:

- **Gruppering** — **Gruppera incidenter efter**: **Monitor**, **Berörd resurs**, **Allt tillsammans**, **Anslutna tjänster**, **Allvarlighetsgrad**, **Titel** eller **Anpassad**. Anpassad lägger till ett steg **Gruppera efter** med de sju reglagen bakom svaren: **Gruppera efter övervakning**, **Gruppera efter incidentallvarlighetsgrad**, **Gruppera efter incidenttitel**, **Gruppera efter incidentetiketter**, **Gruppera efter övervakningsetiketter**, **Gruppera efter anslutna tjänster** och **Gruppera efter påverkad resurs**. Etiketter grupperar efter sin exakta uppsättning. **Gruppera bara incidenter som kommer tätt efter varandra** är påslaget som standard: en incident går bara in i en episod om den kommer inom tidsfönstret från episodens föregående incident. Avstängt fortsätter matchande incidenter att gå in i den öppna episoden tills den är löst. **Namn** följer svaret tills du skriver ditt eget, och **Aktiverad** är påslaget.
- **Vilka incidenter** — **Alla incidenter**, som en ny regel börjar på, grupperar varje ny incident. **Endast incidenter som uppfyller villkoren** öppnar villkoren som snävar in regeln.

Allt annat som en regel kan göra är hopfällt under **Fler fält**, i slutet av steget **Gruppering**, i tre grupper: **Jour och ägarskap** (jourpolicyerna som ska köras när regeln öppnar en episod, **Episodägare** och episodens rolltilldelningar), **Episodens livscykel** (vänta på fler incidenter innan en episod öppnas — ett reglage med ett antal — sedan öppna nyligen lösta episoder igen, vänta innan en episod löses, och lös tysta episoder — vart och ett ett reglage med sina minuter) och **Detaljer** (regelns beskrivning, mallarna för episodens titel och beskrivning, visning av episoder på statussidor och episodens etiketter). Hopfällt nämner rubriken vad det innehåller, och varje inställning som en regel använder säger vad den är satt till — "Jourpolicyer: 2", "Återöppna nyligen lösta episoder: 30 minuter" — så att redigera en regel aldrig döljer vad den gör. Att öppna det lägger inte till något steg: **Skapa grupperingsregel för incidenter** finns på **Vilka incidenter**, det sista steget. Formuläret för larm har inga inställningar för statussidor eller episodroller.

Att öppna nyligen lösta episoder igen är det enda sättet för en episod att flytta sig tillbaka uppåt i sin lista över tillstånd. När en matchande incident kommer inom det antal minuter som inställningen anger, flyttar OneUptime tillbaka den lösta episoden till ditt skapandetillstånd och lägger till incidenten i den. Ingen annan kan det: En tillståndsändring för en episod är bunden av ordningen på dina incidenttillstånd precis som en incidents är, oavsett om den kommer från instrumentpanelen, Slack, Microsoft Teams, API:et eller Terraform (se [Ordningen är en verklig begränsning](/docs/incidents/states-and-severities#ordningen-är-en-verklig-begränsning-inte-en-visningspreferens)). Återöppnandet flyttar inte heller tillbaka episodens incidenter: De som redan är lösta förblir lösta. Grupperingsregler för larm öppnar larmepisoder igen på samma sätt. En episod som öppnas igen kör sina jourpolicyer på nytt, precis som en ny.

**Incidenter som en regel lägger till meddelas tillsammans.** De incidenter som en grupperingsregel lägger till i en episod inom 10 sekunder efter att en har tillkommit nämns i en post i episodens flöde, daterad till när den första av dem tillkom, och den posten publiceras en gång i episodens Slack- eller Microsoft Teams-kanal. En storm av tusen incidenter är ett meddelande, inte tusen. Incidenter som du lägger till själv, eller via API:t eller ett arbetsflöde, publiceras allteftersom du lägger till dem. Grupperingsregler för larm meddelar larmen de lägger till på samma sätt.

**En ny episods larmningar kommer först.** Dess regler och larmningar körs direkt, på servern som öppnade den. Dess Slack- och Microsoft Teams-kanaler och dess meddelande **Episod skapad** körs efter dem i ett bakgrundsjobb, och varje arbetare kör ett fast antal sådana jobb åt gången (`RECORD_CREATED_FOLLOW_UP_CONCURRENCY`, 20 som standard): i en storm väntar de på sin tur i kön, medan larmningar aldrig väntar där. En episod som är löst innan dess jobb körs får ingen egen kanal; dess meddelande **Episod skapad** går ändå till kanalerna som dina regler anger. Stoppar den servern halvvägs (en driftsättning eller en krasch) tar jobbet över ungefär en minut senare. Det kör varje steg som inte blev klart, och en policy som redan har larmat larmar inte igen. Larmepisoder gör likadant.

**Anslutna tjänster** grupperar incidenter efter [tjänstekartan](/docs/telemetry/topology), som OneUptime ritar utifrån dina spår. En incident går in i en öppen episod för regeln när en av dess tjänster — de som är kopplade till den under **Berörda resurser**, och de som är kopplade till dess övervakningar — är, anropar eller anropas av en tjänst för en incident som redan finns i den, så att incidenterna från ett fel som sprider sig till dem som anropar den delar en episod. Ansluten betyder ett anrop bort: två tjänster som bara anropar samma databas eller externa API är inte anslutna. En incident utan tjänst grupperas efter sin första övervakning. Listans kolumn **Gruppering** säger "Incidenter i anslutna tjänster delar en episod". Via API:et och Terraform heter det `groupByConnectedServices`, även på grupperingsregler för larm.

**Vänta på fler incidenter** håller en ensam incident utanför en episod. Det är avslaget tills du slår på det, och frågar då hur många: **Öppna en episod när 3 matchande incidenter pågår**, från 2 till 100. Medan det är påslaget öppnar en incident som inte hittar någon öppen episod i sin grupp att gå in i, och ingen löst episod att öppna igen, ingen episod: Den väntar ensam och larmar bara via sina egna jourpolicyer, precis som en incident som ingen regel matchar. När så många incidenter i gruppen pågår, den inkommande medräknad, öppnar regeln en enda episod med varje incident som väntade och den som kom sist. Episoden tar sin titel, monitor och allvarlighetsgrad från den första av dem och stiger till den allvarligaste, och incidenterna efter dem går in i den som vanligt. Bara incidenter som fortfarande pågår räknas, så en monitor som hela tiden fallerar och återhämtar sig öppnar aldrig en episod på egen hand, och medan **Gruppera bara incidenter som kommer tätt efter varandra** är påslaget måste de också ha kommit inom dess fönster från varandra. Kombinera det med **Allt tillsammans** för att bara öppna en episod vid ett avbrott som utlöser flera monitorer på en gång. Det fungerar med varje svar på **Gruppera incidenter efter**: Med **Titel** får ett problem en episod när det utlöses igen medan det första fortfarande är öppet. Listans kolumn **Gruppering** säger "Öppnar en episod när 3 matchande incidenter pågår". Via API:et och Terraform heter det `enableMinimumIncidentCount` och `minimumIncidentCount`, och på en grupperingsregel för larm `enableMinimumAlertCount` och `minimumAlertCount`.

> [!WARNING]
> En incident som väntar larmar bara via sina egna jourpolicyer. Om regelns **Jourpolicyer** är de enda som larmar för de här incidenterna, larmar en ensam incident ingen förrän tillräckligt många av dem pågår.

Listans kolumn **Gruppering** säger vad varje regel gör — "En episod per monitor", "Nya incidenter läggs till så länge de kommer inom 30 minuter efter den förra" — med en anmärkning för varje livscykelinställning som är påslagen, för jourpolicyerna som den kör och för visning av episoder på statussidor. **Matchningskriterier** visar vilka incidenter den gäller för, och **Status** om den är påslagen.

**Episodägare** är en väljare för personer och team, som öppnas med **Lägg till ägare**. Var och en som du väljer blir ägare av varje episod som regeln öppnar: listad på episodens sida **Ägare** och meddelad som vilken annan ägare som helst. De är på plats innan Slack och Microsoft Teams får veta om episoden, så att en aviseringsregel som frågar vem som äger en episod publicerar dess skapandemeddelande. Bara ditt projekts team och medlemmar kan väljas, och API:t avvisar en regel som nämner ett team från ett annat projekt eller någon som inte är medlem. Den som lämnar projektet senare hoppas över, och den som har en inbjudan som fortfarande väntar blir ägare av episoderna som öppnas efter att den personen har gått med. Ägare gäller för episoder som regeln öppnar efter att du har sparat; episoder som den öppnade tidigare behåller ägarna som de har.

:::details Regler som sparats med en standardansvarig
Regler som sparades innan formuläret frågade efter ägare kan fortfarande ha ett standardteam och en standardanvändare, som formuläret tidigare frågade efter som Default Assign To Team och Default Assign To User. Inget i OneUptime visade den standardansvarige, så den gjorde ingen ansvarig. Att redigera en sådan regel säger det på den hopfällda rubriken **Fler fält** — **Standardansvarig**, och en mening under den som ber dig reda ut det — och att öppna det hopfällda avsnittet visar en rad **Standardansvarig** under **Episodägare** som nämner dem: **Lägg till som ägare** gör dem till ägare av episoderna som regeln öppnar från och med då, och **Ta bort** släpper den gamla inställningen. Båda träder i kraft när du sparar. Tills någon gör det behåller regeln den: API:t returnerar den fortfarande som `defaultAssignToUser` och `defaultAssignToTeam`, och varje ny episod bär den fortfarande som `assignedToUser` och `assignedToTeam` så länge den nämner en medlem och ett av ditt projekts team, men den gör ingen till ägare och skickar ingen någon avisering.
:::

## Jourregler för incidenter

**Incidenter → Regler → Jourregler** (`/dashboard/{projectId}/incidents/settings/on-call-rules`) är där du gör larmning automatisk. Kortet, **Incidentjourregler**, säger vad de gör: larmar automatiskt via jourpolicyer för incidenter som matchar, antingen för att hantera dem eller som observatörer som hålls informerade. Sidan har två flikar: **Incidentregler** och **Episodregler**.

Skapandeformuläret har två steg:

:::steps
1. **Matcha** — **Alla incidenter**, som en ny regel börjar på, eller **Endast incidenter som uppfyller villkoren**, som öppnar regelns villkor. Varje villkor väljer ett kriterium — **Monitorer**, **Allvarlighetsgrader för incidenter**, **Incidentetiketter**, **Övervakningsetiketter**, **Incidenttitel**, **Incidentbeskrivning**, **Övervakningsnamn** eller **Övervakningsbeskrivning** — en operator och ett värde, och läses som en mening: "Om **Incidenttitel** innehåller `database`", "Och **Övervakningsetiketter** har någon av _Production_".
2. **Jourpolicyer** — policyerna som den här regeln larmar, och regelns **Namn**, ifyllt utifrån dem ("Larma Platform on-call") tills du skriver ett eget; dess **Beskrivning** väntar under **Fler fält**. Regeln börjar aktiverad; dess redigeringsformulär lägger till reglaget **Aktiverad**, och listan visar ett grönt märke **Aktiverad** eller ett grått märke **Inaktiverad** per regel.
:::

En regel larmar så snart en incident matchar den. För att låta den vänta på arbetstid i stället svarar du **Endast under arbetstid** på **När ska den här regeln larma?** under **Fler fält**. **Arbetstid** börjar som måndag till fredag, 09:00 till 17:00, i din egen tidszon: välj andra dagar, en annan **Starttid** eller **Sluttid** eller en annan **Tidszon**, så säger en mening under valet vad som händer. I listan visar regeln sin arbetstid under namnet. En incident som matchar utanför de tiderna får en körning som väntar, som **Väntar**, och inte larmar någon; när arbetstiden börjar larmar policyn sin första eskaleringsregel och eskalerar som vanligt. Bekräftas eller löses incidenten först larmas ingen. Ändras incidenten medan den väntar så att den nu matchar en regel som larmar direkt, till exempel för att dess allvarlighetsgrad höjs, börjar körningen larma genast, och incidentens flöde säger varför.

Arbetstiden kan också utelämna ett teams helgdagar: välj en helgdagskalender under **Helgdagar**, nedanför arbetstiden (se [Jourscheman](/docs/on-call/schedules)), så väntar en incident som matchar på en av dess helgdagar till nästa arbetsdag. Med arbetstid måndag till fredag, 08:00 till 16:00, i Europe/Copenhagen och en kalender med 25 december börjar larmningen för en incident klockan 17:00 torsdag den 24 december först klockan 08:00 måndag den 28 december. I listan säger regeln under sitt namn att den inte larmar på helgdagar. Via API:et är kalendern regelns `workingHoursHolidayCalendarId`.

Arbetstid som skrivs med API:et, Terraform eller MCP-servern ligger på de dagar den nämner: `startTime` och `endTime` i varje veckofönster måste infalla på dess `startDay` och `endDay` i regelns `workingHoursTimezone`, annars avvisas skrivningen med en `400` som nämner fönstret och ger en tid på den nämnda dagen att skicka. En dag som utelämnas fylls i utifrån tiden, och en ny `workingHoursTimezone` som skrivs utan arbetstiden behåller arbetstiden på sin klocka, som formuläret gör. En uppgradering av OneUptime flyttade varje sparat fönster vars tider inföll på en annan dag än den det nämnde, och inte på den dagen i någon tidszon, till dagen det nämner, vid samma tid på dygnet, och noterade det i flödet för varje jourpolicy som regeln larmar. Ett fönster som en tidszon kunde förklara lämnades orört, så att det larmar som förut: regeln visar **Arbetstid att kontrollera** under namnet, och dess formulär visar hur fönstret sparades. Välj de dagar du menar och spara sedan regeln. Detsamma gäller regler för larm, larmepisoder och incidentepisoder.

En regel larmar personerna i sina policyer för att hantera incidenten: den som bekräftar larmet bekräftar incidenten. För att hålla ett team informerat medan ett annat hanterar den, till exempel ett tillsynsteam som ska få veta om varje kritisk incident, svarar du **Observatörer** på **Larma personerna i de här policyerna som** under **Fler fält**. Deras larm säger att de är observatörer, och bekräftar de det säger det bara att de har sett det: incidenten bekräftas inte, ingen annans larm stoppas, och ingen blir dess Incidentansvarig. Deras larm fortsätter tills någon av dem svarar eller incidenten är löst, och en Slack- eller Microsoft Teams-regel som bjuder in jourhavande till incidentens kanal utelämnar dem. I listan säger regeln under sitt namn att den larmar som observatörer. En policy som en matchande regel larmar för att hantera incidenten och en annan som observatörer larmar för att hantera den.

Regler körs när en incident deklareras, och igen varje gång dess allvarlighetsgrad eller etiketter ändras medan den är öppen. Höjs den till en allvarlighetsgrad som en regel matchar, eller får den en etikett som en regel matchar, larmar den regelns policyer då, för att hantera incidenten eller som observatörer, och incidentens flöde säger att regeln nu matchar den, och varför. En policy som redan har larmat om incidenten larmar inte igen, om den inte larmade som observatörer och nu ska hantera den. Ingenting görs om när incidenten slutar matcha, och en ändrad titel, beskrivning eller monitor kör inte reglerna igen.

En regel kan tillhöra team. **Ansvariga team** under **Fler fält** förbehåller den de team du väljer: bara deras medlemmar och Projektadministratörer kan redigera eller ta bort den, och alla andra som ser regler ser den skrivskyddad. En regel som inget team äger kan ändras av alla som får redigera jourregler, och episodregler kan också tillhöra team. Se [Regler som tillhör team](/docs/permissions/index#regler-som-tillhör-team).

### Så avgörs matchning

Reglerna som sidan själv har med är värda att göra till dina egna:

- Med två eller fler villkor väljer du **Matcha alla** (varje villkor måste vara sant) eller **Matcha något** (ett räcker). En regel utan villkor matchar varje incident.
- Ett listkriterium — **Monitorer**, **Allvarlighetsgrader för incidenter**, **Incidentetiketter**, **Övervakningsetiketter** — använder **Har någon av**, **Har alla** eller **Har ingen av** värdena som du väljer.
- Ett textkriterium — incidentens titel och beskrivning, dess monitorers namn och beskrivningar — använder **Innehåller**, **Innehåller inte**, **Lika med**, **Inte lika med**, **Börjar med** eller **Slutar med**, utan hänsyn till versaler och gemener, eller **Matchar mönster** / **Matchar inte mönster** för ett reguljärt uttryck utan skillnad på versaler och gemener eller ett jokertecken `*`. Ett nytt textvillkor börjar på **Innehåller**.
- **Alla matchande regler utlöses.** Det finns ingen prioritet och ingen kortslutning.
- Uppsättningen policyer som faktiskt körs är unionen av varje matchande regels policyer plus alla policyer som har kopplats till incidenten för hand eller av en mall, utan dubbletter, så att varje policy körs högst en gång. När två matchande regler larmar samma policy larmar den så snart någon av dem tillåter det: direkt vinner över arbetstid.

> [!NOTE]
> Allvarlighetsgraden är ett matchningskriterium här och ingen annanstans. Det finns inget jourfält på en allvarlighetsgrad för incidenter — att välja "Kritisk incident" larmar inte i sig någon. Vill du att allvarlighetsgraden ska styra larmningen skriver du en jourregel som matchar på den.

## Koppla jourpolicyer direkt

Regler är inte den enda vägen. Varje incident har en egen lista över jourpolicyer, som visas som fältet **Jourpolicy** i steget **Jour och roller** i deklarationsguiden och i steget **Jour** i en incidentmall. Fältets beskrivning säger när de larmas: så snart incidenten har deklarerats.

När en incident skapas kör OneUptime etikettreglerna, sedan jourreglerna (som slår ihop sina matchande policyer med incidentens lista), sedan runbook-reglerna — och om den resulterande listan inte är tom körs varje policy i den. Körningarna sker parallellt och avgörs oberoende av varandra, så att en policy som misslyckas inte stoppar de andra. Varje körning märks med incidenten som utlöste den och med aviseringshändelsetypen för en skapad incident.

För att se vad som hände öppnar du incidenten och väljer **Jourexekveringar** i dess sidomeny (`/dashboard/{projectId}/incidents/{incidentId}/on-call-policy-execution-logs`).

## Styr incidenter från arbetsflöden

Utlösare för arbetsflöden för incidenter är inte handskrivna — OneUptime genererar dem från datamodellerna, så varje modell i incidentfamiljen får komponenterna **Vid skapande: X**, **Vid uppdatering: X**, **Vid skapande eller uppdatering: X** och **Vid borttagning: X**, namngivna efter modellens namn i singular. De viktigaste är **Vid skapande: Incident**, **Vid uppdatering: Incident**, **Vid skapande eller uppdatering: Incident** och **Vid borttagning: Incident**. Du hittar dem i panelen **Lägg till utlösare** på `/dashboard/{projectId}/workflows`, under **OneUptime-resurser** → **Incident**; de två första finns också under **Populära**.

Samma generering ger dig utlösare för själva konfigurationen: **Vid skapande: Incidentstatus**, **Vid uppdatering: Incidentallvar**, **Vid skapande: Incidentmall**, **Vid skapande: Anteckningsmall för incidenter**, **Vid skapande: Tillståndstidslinje för incident**, **Vid skapande: Offentlig incidentanteckning**, **Vid skapande: Intern incidentanteckning**, **Vid skapande: Jourregel för incidenter**, **Vid skapande: Incidentroll**, **Vid skapande: Incidentmedlem** och fler. Varje modell får också matchande åtgärdskomponenter — **Hitta Incident (en post)**, **Skapa Incident (en post)**, **Uppdatera Incident (en post)**, **Ta bort Incident (en post)** och deras motsvarigheter för många rader — så en utlösare och en åtgärd med liknande namn står sida vid sida i samma kategori. **Vid skapande: Incident** startar ett arbetsflöde; **Skapa Incident (en post)** öppnar en incident.

Några detaljer som spelar roll när du kopplar ihop dem:

- **Vid uppdatering: X** tar ett valfritt argument **Fält att bevaka** som snävar in utlösaren till uppdateringar som ändrar specifika fält, vad de än ändras till: ett reglage som stängs av eller ett fält som rensas räknas också. Ett fält som sparas med värdet som det redan har är ingen ändring, så ett redigeringsformulär som skickar tillbaka det vid varje sparning väcker inte arbetsflödet. Lämna det tomt för att utlösa vid varje ändring. Kommer en uppdatering in utan en registrering av vilka fält som ändrades hoppas filtret över och arbetsflödet körs ändå.
- **Vid skapande eller uppdatering: X** körs en gång för varje ny post och en gång för varje uppdatering som dess egna **Fält att bevaka** släpper igenom, så att ett arbetsflöde hanterar båda. Utöver posten skickar den vidare `what-happened`: `created` eller `updated`.
- **Vid skapande: X**, **Vid uppdatering: X** och **Vid skapande eller uppdatering: X** tar ett obligatoriskt argument **Fält att skicka vidare**; **Vid borttagning: X** tar inga argument.
- Alla fyra har en enda utgångsport **Framgång**, och var och en accepterar ett ID-argument så att du kan köra arbetsflödet för hand mot en post.
- Namnen kommer från modellens namn i singular, inte från dess tabellnamn — därför ser du **Vid skapande: Ägarteam för incident** och **Vid skapande: Ägaranvändare för incident** i stället för namn i tabellform.
- Det finns inga utlösare för definitioner av anpassade incidentfält. Den modellen är den enda medlemmen i incidentfamiljen där arbetsflöden är avstängda.

För att bygga resten av arbetsflödet, se [Skapa ett arbetsflöde](/docs/workflows/authoring) och [Arbetsflödesvariabler](/docs/workflows/variables).

## Vad du kan läsa härnäst

:::cards
- [Deklarera en incident](/docs/incidents/declaring-incidents): Var mallar, anpassade fält och roller dyker upp när du deklarerar.
- [Incidentstatusar och allvarlighetsgrader](/docs/incidents/states-and-severities): Inställningssidorna för tillstånd och allvarlighetsgrader, och vad flaggorna gör.
- [Länkade larm](/docs/incidents/linked-alerts): Vad reglagen för länkade larm gör med en incidents larm.
- [Översikt över arbetsflöden](/docs/workflows/index): Automatisera ovanpå incidentutlösarna.
:::
