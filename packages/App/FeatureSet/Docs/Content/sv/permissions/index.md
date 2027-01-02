# Användare, team och behörigheter

Allt i OneUptime finns inuti ett **projekt**. Vem som får göra vad i projektet avgörs av tre saker: **användarna** i det, de **team** användarna tillhör och de **behörigheter** som teamen har fått.

> [!IMPORTANT]
> **Användare har aldrig behörigheter direkt.** En användares åtkomst är unionen av behörigheterna från alla team hen tillhör i projektet. Vill du ändra vad någon får göra ändrar du hens teammedlemskap eller teamets behörigheter.

**Ägare** är en separat idé. En ägare är den som ansvarar för en viss resurs — en monitor, en incident, en instrumentpanel. Ägare aviseras om sina resurser, och behörigheter kan om du vill smalnas av till "bara det jag äger".

## Så fungerar åtkomst

```mermaid title="Så får en person och en API-nyckel åtkomst"
flowchart TB
    User["En användare<br/>(ett konto)"]
    subgraph Project["Ett projekt"]
        direction TB
        Key["En API-nyckel"]
        Team["Team"]
        Allow["Tillåtna<br/>behörigheter,<br/>var och en med<br/>en omfattning:<br/>Alla, Ägda<br/>eller Etiketter"]
        Block["Blockerade<br/>behörigheter,<br/>som alltid<br/>vinner"]
        KeyRules["Nyckelns<br/>egna tillåtna<br/>och blockerade<br/>behörigheter"]
        Resources["Monitorer,<br/>incidenter,<br/>statussidor<br/>och mer"]
    end
    User -->|"medlem i"| Team
    Team --> Allow
    Team --> Block
    Key --> KeyRules
    Allow -->|"når"| Resources
    KeyRules -->|"når"| Resources
    Block -.->|"tar bort"| Resources
    Allow ~~~ Block
```

| Begrepp | Vad det är |
| --- | --- |
| Användare | Ett enda OneUptime-konto. En inloggning, valfritt antal projekt. |
| Projekt | Hyresgästgränsen. Monitorer, incidenter, team och data hör till exakt ett projekt. |
| Team | En namngiven grupp i ett projekt som bär behörigheter. |
| Teammedlem | En användare som har bjudits in till ett team och accepterat. |
| Behörighet | En enskild förmåga, t.ex. `CreateProjectMonitor`, eller en roll som samlar många, t.ex. `MonitorAdmin`. |
| Anpassad roll | En uppsättning behörigheter som du namnger en gång och ger till team och API-nycklar. |
| Omfattning | Hur långt en tillåten behörighet når: alla resurser, bara ägda eller bara etiketterade. |
| Ägare | En användare eller ett team som har markerats som ansvarig för en viss resurs. |
| Etikett | En märkning du sätter på resurser, som används för att begränsa behörigheter och för att organisera. |

## Användare

Ett användarkonto är globalt för OneUptime-instansen — samma inloggning fungerar i alla projekt som användaren har bjudits in till.

En användare är "i" ett projekt när hen är medlem i **minst ett team** i det. Det finns inget separat steg "lägg till användare i projekt": att bjuda in någon till ett projekt är att bjuda in hen till ett team.

:::steps
1. Öppna **Användare** i menyn **Produkter**, under **Inställningar**, och klicka på **Bjud in användare**. Listan visar alla i projektet och status för deras inbjudningar.
2. Skriv in personens **E-post**. Den som ännu inte har ett OneUptime-konto får också ange ett **Namn**.
3. Välj personens **Team**, som avgör vad hen får göra, och klicka på **Bjud in**.
4. Personen accepterar via klockan uppe till höger, på **Projektinbjudningar**, och är med i projektet från och med då.
:::

- Inbjudningar skapar en väntande teammedlem. Användaren räknas som projektmedlem — och får någon behörighet alls — **först efter att ha accepterat inbjudan.** På en självhostad server som [lägger till personer utan inbjudan](/docs/permissions/inviting-people#lägg-till-personer-utan-inbjudan) räknas användaren som det direkt.
- **Bjud in användare** börjar på projektets medlemsteam: teamet som har `ProjectMember` för hela projektet, alltså **Members** om du inte har döpt om det. Välj ett annat team för att ge personen mer eller mindre åtkomst. Inget är valt när du själv inte skulle få bjuda in till det teamet — att bjuda in någon lämnar vidare teamets behörigheter, och du kan bara lämna vidare behörigheter som du själv har — eller när projektet inte har något sådant team. Administratörspanelen börjar på samma team överallt där en administratör av instansen lägger till någon i ett projekt: **Bjud in användare** på ett projekt, **Lägg till i projekt** på en användare och på flera användare samtidigt, och projekten som är kopplade till en [global SSO-leverantör](/docs/identity/global-sso).
- Tar du bort en användare från alla team i ett projekt förlorar hen åtkomsten till projektet från sin nästa begäran — även medan hen är inloggad. Kontot och hens andra projekt påverkas inte. Hen tas bort från projektets jourscheman, eskaleringsregler och åsidosättningar, från rollerna i dess öppna incidenter och episoder och från ägarna av dess resurser; lösta incidenter behåller uppgiften om vem som ägde och ledde dem.
- Tar du bort någons åtkomst som huvudadministratör i Admin Dashboard på en självhostad installation förlorar hen den från sin nästa begäran — även medan hen är inloggad. Hen förblir inloggad och behåller de projekt hen är medlem i.
- Den som lämnar ett projekt får inte längre dess aviseringar. Personens egna aviseringsmetoder, -regler och -inställningar för projektet tas bort tillsammans med det sista teamet — e-post, SMS, samtal, WhatsApp, Telegram, push, webhook, Slack och Microsoft Teams, e-postsammanfattningen och det ännu inte skickade e-postmeddelandet, numret för inkommande samtal och jourpåminnelserna —, så den som går med igen börjar från standardinställningarna. Det som fortfarande nämner personen, till exempel användaren som en regel för inkommande samtal ringer eller en ägare som behålls på en löst incident, aviserar inte längre personen: ingenting skickas för ett projekts räkning till någon som inte är medlem, och en väntande inbjudan är ännu inget medlemskap. De ställena visar **Inte längre medlem** bredvid namnet, så att du kan sätta in någon annan. Den som är inbjuden och inte har accepterat än visar i stället **Inbjudan inte accepterad än**. Om en åsidosättning skickar någons larm vidare till en person som har lämnat projektet larmas i stället den som åsidosättningen täcker. Att lämna projektet kopplar också bort de MCP-klienter som personen har anslutit till projektet, och personens personliga länk till jourkalendern visar därefter en tom kalender. På OneUptime Cloud bekräftar den som kommer tillbaka via projektets enkel inloggning (SSO) den på nytt från sin e-postkorg.
- Om projektet kräver SSO och en användare ännu inte autentiserat sig via identitetsleverantören behandlas hen som obehörig SSO-användare och ser ingenting förrän det skett. Se [SSO](/docs/identity/sso).
- Med SCIM konfigurerat kan din identitetsleverantör skapa, uppdatera och ta bort användare och deras teammedlemskap automatiskt. Se [SCIM](/docs/identity/scim).

## Team

Team är vägen som behörigheter tar till människor. Varje nytt projekt börjar med tre:

| Team | Behörighet det har | Redigerbart |
| --- | --- | --- |
| Owners | `ProjectOwner` | Nej. Har alltid minst en medlem. |
| Admin | `ProjectAdmin` | Nej |
| Members | `ProjectMember` | Ja — det här är en utgångspunkt, ändra det fritt |

Teamen **Owners** och **Admin** är avsiktligt låsta: deras behörigheter går inte att redigera och teamen kan varken tas bort eller döpas om. Det är detta som hindrar ett projekt från att av misstag låsa ut sig självt. Owners-teamet måste alltid behålla minst en medlem.

`ProjectOwner` är den högsta åtkomstnivån: fakturering, radera projektet och allt en administratör kan göra. `ProjectAdmin` täcker allt utom fakturering och radering av projektet.

Att slå på eller av SMS, telefonsamtal, WhatsApp eller Telegram för projektet räknas som fakturering, eftersom varje meddelande kostar pengar. Bara `ProjectOwner`, rollen `BillingAdmin` (**Faktureringsadministratör**) och behörigheten `ManageProjectBilling` (**Manage Billing**) kan ändra de reglagen, under **Projektinställningar > Aviseringar > Aviseringskanaler** — inte `ProjectAdmin`.

Att fylla på projektets förbetalda saldon räknas också som fakturering. På OneUptime Cloud betalas SMS, telefonsamtal, WhatsApp och Telegram från saldot under **Projektinställningar > Aviseringar > Aviseringskanaler**, och AI från AI-krediterna under **Projektinställningar > AI > AI-krediter**. Bara en Projektägare eller någon med **Manage Billing** kan fylla på dem eller ändra deras **Automatisk påfyllning** — inte en Projektadministratör. Ett meddelande om ett saldo som håller på att ta slut säger vem som kan fylla på det, och bara de personerna får en knapp **Fyll på saldo** som fungerar, eller en länk till sidan.

Skapa hur många extra team du vill — "Frontend-jour", "Support", "Skrivskyddade granskare" — och ge varje team de behörigheter det behöver. På OneUptime Cloud kräver det Scale-planen att skapa ett team och ändra dess behörigheter.

**Att skapa ett team** frågar efter ett namn och teamets **Åtkomst**, alltså vad teamets medlemmar får göra:

| Åtkomst | Vad teamets medlemmar får göra |
| --- | --- |
| Projektadministratör | Skapa, ändra och ta bort allt i projektet, även dess inställningar. Inte fakturering, och inte radering av projektet. |
| Projektmedlem | Skapa, ändra och ta bort monitorer, incidenter, statussidor och projektets övriga resurser. |
| Tittare | Läsa allt i projektet och inte ändra något. |
| Välj behörigheter senare | Inget ännu. Valt från början. |

:::steps
1. Öppna **Team** i menyn **Produkter**, under **Inställningar**, och klicka på **Skapa team**.
2. Skriv in teamets **Namn** och välj dess **Åtkomst**. Ett namn som ett annat team i projektet redan har avvisas, oavsett stora och små bokstäver och mellanslag, så att varje teamväljare skiljer teamen åt. Beskrivningen finns under **Fler fält**.
3. Skapa teamet. Ett team med en roll öppnas på sin sida **Medlemmar**, redo att bjuda in personer; med **Välj behörigheter senare** öppnas det på sin sida **Behörigheter**, där du lägger till en smalare roll som `IncidentMember` eller enstaka behörigheter.
:::

Rollen du väljer blir teamets första behörighet, för alla resurser i projektet, så snart teamet finns — precis som om du hade lagt till den med **Lägg till roll** på teamets sida Behörigheter. Du erbjuds bara de roller du själv har, eftersom alla du bjuder in till teamet får dess behörigheter, och den som får skapa team men inte ändra vad de får göra tillfrågas inte. Om rollen inte kan läggas till skapas teamet ändå, och ett meddelande ovanför listan länkar till det.

Var du hittar det: öppna ett team under **Team** för att nå **Medlemmar** och **Behörigheter**; dess anpassade roller och **Blockera behörigheter** finns under **Fler inställningar** längst ned på sidan Behörigheter, vars hopfällda rubrik visar hur många av varje teamet har. Listan **Team** märker ett team som har samma namn som ett annat team, från tiden innan namn behövde skilja sig åt, med **Samma namn som ett annat team** och visar hur många det är: jämför deras medlemmar och byt sedan namn på ett av dem med **Byt namn** på dess rad.

Ett teams sida har kortet **Används av**: jourpolicyerna vars eskaleringsregler larmar teamet, och allt teamet äger, från monitorer och statussidor till SLO:er, instrumentpaneler, infrastruktur och incidenter. När du tar bort ett team, på dess sida eller från listan, sägs detta först: dess policyer slutar larma dess medlemmar, och det äger dem inte längre. Det du inte får öppna räknas men namnges inte.

## Behörigheter

En behörighet är en enskild förmåga. Det finns två sätt att dela ut dem, och båda finns på teamets flik **Behörigheter**.

### Roller

En roll samlar ett helt produktområde på en av tre nivåer:

- **Admin** — det som Member gör, plus områdets egen konfiguration, som allvarlighetsgrader och tillstånd för incidenter och larm, monitorstatusar och underhållstillstånd.
- **Member** — det dagliga arbetet: skapa, ändra och ta bort områdets resurser, med anteckningar, ägare och mallar. För statussidor och jour gör Member allt som Admin gör.
- **Viewer** — bara läsning.

`MonitorAdmin`, `IncidentMember`, `StatusPageViewer` och så vidare. Roller är nästan alltid det du vill ha — de förblir korrekta i takt med att OneUptime lägger till funktioner, eftersom en ny monitorrelaterad tabell läggs till i de befintliga monitorrollerna i stället för att kräva en ny tilldelning från dig.

**Lägg till roll** frågar först hur långt rollen når. **Hela projektet** visar de fyra roller som når hela projektet — Projektägare, Projektadministratör, Projektmedlem och Tittare — var och en med en rad om vad den är till för. **Ett område** visar områdena, vart och ett med sin produkts ikon: välj ett, och sedan nivån. **Sök roller** hittar vilken roll som helst efter namn, område eller vad den gör.

Arbetsflöden och runbooks är undantaget. Båda kör kod i ditt projekt — ett arbetsflöde sina steg, en runbook sina skript på dina Runners —, så `WorkflowMember` öppnar arbetsflöden och deras körningar och kör dem manuellt, och `RunbookMember` öppnar runbooks och deras körningar och kör dem: den startar en körning, slutför eller hoppar över dess steg och avbryter den. Ingen av dem skapar, ändrar eller tar bort det den kör; `WorkflowAdmin` och `RunbookAdmin` bygger dem. En roll kör bara de runbooks som dess omfattning når, så en `RunbookMember` som är begränsad till några etiketter kör de runbooks som bär dem. Se [Behörigheter för arbetsflöden](/docs/workflows/configuration#behörigheter) och [Behörigheter för runbooks](/docs/runbooks/configuration#behörigheter).

Ett områdes regler (etikett-, ägar-, jour-, grupperings- och påminnelseregler), anpassade fält, SLA:er och hemligheter är projektkonfiguration: de kräver `ProjectAdmin`, oavsett vilken områdesroll någon har. Detsamma gäller API-nycklar, team och deras behörigheter, etiketter, SSO och domäner — Settings-rollerna tar hand om projektets tjänster, sonder, infrastruktur och integrationer, inte om vem som får göra vad.

Fakturering har tre egna roller. `BillingViewer` läser projektets fakturering — planen och prenumerationen, fakturor, användning, saldon, AI-krediter, betalningsmetoder och faktureringskontaktuppgifterna — och ändrar ingenting. `BillingMember` laddar dessutom ned fakturor och ändrar faktureringskontaktuppgifterna. `BillingAdmin` gör det som `BillingMember` gör och slår på och av SMS, telefonsamtal, WhatsApp och Telegram. Att ändra planen, betalningsmetoderna eller saldona och att betala fakturor kräver `ProjectOwner` eller **Manage Billing**; på faktureringssidorna är de knapparna låsta för alla andra och säger vem som får använda dem.

Alla {{PERMISSION_ROLE_COUNT}} roller finns i [Behörighetsreferensen](/docs/permissions/reference).

### Produktnivåer

En produktnivå ger ett team en enda produkt, på en enda nivå, och inget annat av projektet: `CloudAdmin`, `NetworkViewer`, `HostMember`. Varje nivå gör med produktens egna poster det som en projektövergripande roll gör med alla poster:

- **Tittare** läser där det som rollen Tittare läser, och ändrar ingenting.
- **Medlem** skapar, ändrar och tar även bort produktens poster, som en Projektmedlem gör.
- **Administratör** gör där även det som en Projektadministratör gör: produktens inställningar, dess anslutningar och inloggningsuppgifter och dess etikett- och ägarregler.

En nivå når aldrig en annan produkt, och inte heller projektets inställningar, team, medlemmar, API-nycklar, SSO eller fakturering.

:::steps
1. Öppna teamets sida **Behörigheter**.
2. Välj under **Produktåtkomst** en nivå för varje produkt som teamet arbetar med. Töm en produkts nivå för att ta produkten från teamet igen.
:::

- **Monitorer, Incidenter och de andra områdena med egna roller** ges med **Lägg till roll**, under **Ett område**. Detsamma gäller Telemetry-rollerna, för Loggar, Mätvärden, Spår, Profiler och Undantag, och Security-rollerna.
- **AI / LLM, Inventarie och Formulär** har bara nivåerna Tittare och Administratör, eftersom en Projektmedlem inte ändrar något i dem.
- **En nivå är en behörighet som alla andra.** Du kan begränsa den till några etiketter eller till ägda poster i tabellen med behörigheter, blockera den, lägga den i en anpassad roll eller ge den till en API-nyckel. Som med alla behörigheter kan du bara ge en nivå om du själv har den, om du inte är Projektägare. Om en blockering tar ifrån dig en del av en nivå kan du inte heller ge den nivån; en Projektägare kan fortfarande det, men inte till en API-nyckel. Ett arbetsflöde agerar som Projektadministratör om inte [Kör som](/docs/workflows/configuration#kör-som) säger något annat, så detsamma gäller allt som låter någon bygga arbetsflöden i hela projektet, till exempel Projektmedlem eller `WorkflowAdmin`, om en blockering tar ifrån dig en del av Projektadministratör.
- **En nivå läser produktens poster, inte dess telemetri.** Ett team med `HostViewer` ser projektets värdar och behöver även `TelemetryViewer` för deras diagram.
- **Monitorstatusar och sonder är gemensamma för hela projektet.** Varje medlem läser vad en status heter, precis som de läser etiketter. Den som får konfigurera något som en sond arbetar för, till exempel en nätverksenhet, ett vCenter eller en databas, väljer en av projektets sonder till det.

### Granulära behörigheter

Varje enskild förmåga kan också tilldelas ensam — `CreateProjectMonitor`, `ReadProjectIncident`, `DeleteProjectStatusPage` och {{PERMISSION_TOTAL_COUNT}} andra. Använd dem när en roll är för bred och du behöver dela ut exakt en sak.

En behörighet att ändra eller ta bort något når bara det du också får läsa, så ge motsvarande läsbehörighet tillsammans med den: `EditProjectIncident` ändrar ingen incident utan `ReadProjectIncident`. En post som läses genom en annan, till exempel en anteckning på en incident, behöver också en behörighet att läsa den andra posten: `ReadIncidentInternalNote` når ingen anteckning utan en behörighet att läsa incidenter, och `CreateIncidentInternalNote` lägger bara till en anteckning på en incident du får läsa. Rollerna har redan båda.

Det här är också nycklarna du använder när du skapar API-nycklar, och de som API:et och Terraform-providern förväntar sig.

Hela listan finns i [Behörighetsreferensen](/docs/permissions/reference).

### Anpassade roller

En anpassad roll är en uppsättning behörigheter som du namnger en gång och ger till team och API-nycklar: till exempel en "Incidenthanterare" med `IncidentMember`, `AlertMember` och `OnCallViewer`, eller en "Teamledare". Varje team och varje nyckel du ger den till får samma behörigheter, och du ändrar dem för alla på ett ställe. På OneUptime Cloud kräver anpassade roller Scale-planen, liksom att ändra ett teams behörigheter. Självhostade ingår de i Enterprise Edition: i Community Edition fortsätter de roller som dina team och API-nycklar redan har att gälla, och de kan tas från ett team eller en nyckel eller tas bort, men inte skapas eller ändras.

:::steps
1. Öppna **Team** i menyn **Produkter**, under **Inställningar**. Fäll ut **Inställningar** i sidomenyn, välj **Roller** och klicka på **Skapa Anpassad roll**.
2. Skriv dess **Namn** och välj under **Behörigheter** de inbyggda roller den samlar, för varje resurs i projektet. Beskrivningen finns under **Fler fält**.
3. Skapa rollen. Den öppnas på sin sida, där **Lägg till roll** lägger till ytterligare en inbyggd roll och **Lägg till behörighet** (i kortets meny **⋯**) en enstaka behörighet, var och en med omfattning och etiketter, som på ett team.
4. Klicka på **Ge till ett team** under **Team med den här rollen**, eller på **Ge till en API-nyckel** under **API-nycklar med den här rollen**. Ett teams sida **Behörigheter** och en API-nyckels sida har också **Lägg till anpassad roll**, under **Fler inställningar**, och **Skapa team** och **Skapa API-nyckel** erbjuder under **Åtkomst** de anpassade roller du skulle kunna ge.
:::

- Ett teams medlemmar får varje behörighet i teamets anpassade roller, med samma omfattning och samma etiketter, precis som om teamet hade dem själv. En blockering på teamet vinner fortfarande.
- En roll förblir kopplad till de team och API-nycklar som har den: en ändring av den når alla direkt, och rollens sida säger hur många team, personer och nycklar det är. Den når också de arbetsflöden som körs som den, och som rollens sida listar under **Arbetsflöden som körs som den här rollen**. **Ta bort** tar rollen från ett team eller en nyckel. Tar du bort själva rollen förlorar varje team och varje nyckel som har den dess behörigheter; de behåller allt annat de har. Arbetsflöden som körs som rollen skulle stanna, så borttagningen listar dem och frågar vad de ska köras som från och med nu: standardbehörigheterna eller en annan roll du kunde ge ett team. Den som inte kan redigera arbetsflöden kan inte ta bort den förrän de har ändrats.
- Du kan bara lägga i en roll, och ge ett team eller en API-nyckel som roll, det du kunde ha gett det direkt: en roll med en behörighet som du inte har med samma eller en bredare omfattning, eller som en blockering tar ifrån dig en del av, avvisas, och avvisningen namnger behörigheten och blockeringen. En roll innehåller aldrig `ProjectOwner`, och **Owners** och **Admin** får aldrig någon.
- Ett teams sida **Behörigheter** och en API-nyckels sida visar deras anpassade roller under **Fler inställningar**, efter deras egna behörigheter; den hopfällda rubriken säger hur många de har. Vad en roll ger ändras på rollens sida, inte på teamets eller nyckelns.
- En API-nyckel får varje behörighet i sina anpassade roller, med samma etiketter, som om nyckeln hade dem själv, och en blockering på nyckeln vinner fortfarande. En behörighet som rollen begränsar till det någon äger ger en nyckel ingenting: en nyckel äger ingenting.
- De inbyggda rollerna listas under **Inbyggda roller**, längst ned på sidan **Roller**.

### Tillåt och blockera

Varje team har två listor:

- **Behörigheter** (tillåt) — vad det här teamet får göra.
- **Blockera behörigheter** — vad det här teamet aldrig får göra, oavsett någon tillåtande post.

Båda finns på teamets sida **Behörigheter**. Få team behöver en blockering, så blockerade behörigheter är hopfällda under **Fler inställningar** längst ned på sidan.

> [!WARNING]
> **Blockering vinner alltid.** En blockeringspost utan etiketter tar bort förmågan helt för teamet. En blockeringspost med etiketter tar bara bort den för resurser som bär de etiketterna — användbart för "det här teamet får redigera monitorer, utom de med etiketten Production". En körning av ett runbook har inga etiketter, så för att starta körningar och föra dem vidare räknas runbookets etiketter.

En behörighet kan inte bära begränsningsetiketter i båda listorna samtidigt; OneUptime avvisar den andra med en förklaring.

En användares tillåtande poster läggs ihop över alla hens team, men en blockering gäller allt användaren gör: en blockering utan etiketter i ett team tar bort förmågan även där ett annat team tillåter den, och en blockeringspost ger aldrig något. Har någon mindre åtkomst än du väntar dig, leta efter en blockering i vart och ett av hens team; har hen mer, leta efter en tillåtelse i varje team.

### Ändra ett tillstånd

En incident, ett larm, en larm- eller incidentepisod och en underhållshändelse byter tillstånd, och en monitor byter status, genom en ny rad på deras tillståndstidslinje. **Bekräfta**, **Lös**, **Ändra tillstånd**, sidan **Tillståndstidslinje**, API:et och arbetsflöden lägger alla till en. Att lägga till den kräver tidslinjens egen skapandebehörighet, tillsammans med en behörighet att läsa posten som den ändrar:

| För att ändra tillståndet för | Krävs |
| --- | --- |
| En incident | **Create Incident State Timeline** |
| Ett larm | **Create Alert State Timeline** |
| En larmepisod | **Create Alert Episode State Timeline** |
| En incidentepisod | **Create Incident Episode State Timeline** |
| En underhållshändelse | **Create Scheduled Maintenance State Timeline** |
| En monitor (dess status) | **Create Monitor Status Timeline** |

Posten får sedan det nya tillståndet från OneUptime självt, med det som hör till, som när en episod löstes eller när en underhållshändelse nästa gång påminner sina prenumeranter. En ändring kräver alltså inte också en behörighet att redigera posten: en anpassad roll med **Create Incident State Timeline** men utan **Edit Incident** ändrar en incidents tillstånd. För att hindra ett team från att ändra tillstånd blockerar du tidslinjens skapandebehörighet; en blockering av **Edit Incident** låter tillståndsändringar vara. Etiketter, ägare och privata poster smalnar av tidslinjens skapandebehörighet som de smalnar av alla andra, genom posten vars tillstånd den ändrar: se reglerna för omfattning nedan.

Bara tillståndet skrivs åt dig. En anteckning som skickas med en ändring skickas som du och kräver anteckningens egen behörighet, som beskrivs i [Meddela statussidans prenumeranter om en tillståndsändring](/docs/incidents/states-and-severities#meddela-statussidans-prenumeranter-om-en-tillståndsändring). Att bekräfta en incidents larm medan du deklarerar den kräver detsamma som att bekräfta vart och ett av dem på sin egen sida: **Create Alert State Timeline**, avsmalnad genom varje larm, och ingen **Edit Alert**. Se [Bekräfta larmen medan du deklarerar](/docs/incidents/linked-alerts#bekräfta-larmen-medan-du-deklarerar).

## Omfattning: hur långt en tillåten behörighet når

Varje tillåten behörighet ges med en omfattning: när du lägger till den ligger **Omfattning** under **Fler fält** och börjar på det första av dessa svar:

| Omfattning | Betydelse |
| --- | --- |
| Alla resurser i projektet | Standard, och det de flesta team behöver. Behörigheten gäller för alla matchande resurser. |
| Bara resurser som de äger | Behörigheten gäller bara resurser som den agerande personen, eller teamet den har getts till, äger – inte resurser som bara ett annat av personens team äger. |
| Bara resurser med vissa etiketter | Behörigheten gäller bara resurser som bär minst en av de valda etiketterna. |

En roll erbjuds alla tre svaren. En enskild behörighet, tillagd med **Lägg till behörighet**, erbjuds en omfattning överallt där en omfattning smalnar av den, med bara de svar som gör det: **Create Workflow** kan begränsas till de arbetsflöden ett team äger, eller till några etiketter, precis som **Edit Workflow** kan, medan en behörighet för något som alla delar, som **Create Label**, inte erbjuder någon omfattning, eftersom ingen skulle smalna av den. En API-nyckels enskilda behörighet tar etiketter överallt där etiketter smalnar av den. En blockering är aldrig begränsad till ägda resurser: den tar bort en behörighet överallt eller, med etiketter, från resurserna som bär dem.

**Ägda** är det enklaste sättet att bygga en modell där "ni sköter era egna tjänster": ge ett team `MonitorAdmin` med omfattningen Ägda och gör sedan teamet till ägare av de monitorer det ansvarar för. Det smalnar av varje resurs som kan ha ägare — monitorer, incidenter, instrumentpaneler, tjänster, monitorgrupper, jourscheman och liknande — och det som hör till dem, som lagren i ett jourschema. Sonder, Runners, AI-agenter, jourscheman, nätverksplatser och incident- och underhållsmallar är det som andra resurser ställs in med, så en behörighet med omfattningen Ägda läser fortfarande alla, och du kan välja vilken som helst av dem; den ändrar och tar bara bort dem som du eller dina team äger. En Runners nyckel, som låter den som har den uppträda som Runnern, visas bara på de Runners som du eller dina team äger. Projektkonfiguration (incidenttillstånd, etiketter) har ingen ägare, så en roll med omfattningen Ägda beter sig normalt där. Data Observabilitys egna sidor håller sig också till ditt omfång: **Översikt**, **Problem** och talet vid **Översikt** räknar och visar bara de tabeller, kontroller och pipelines du får läsa, och en åtgärd på en tabell eller kontroll, som **Kör nu**, når bara en du får läsa eller ändra.

Ett teams behörighet med omfattningen Ägda når det som teamet äger, inte det som personens andra team äger. Den som är med i två team, det ena med `IncidentMember` med omfattningen Ägda och det andra med `Viewer` med omfattningen Ägda, ändrar de incidenter som det första teamet äger och de som personen själv äger, och kan bara se de incidenter som det andra teamet äger. En behörighet med omfattningen Ägda lägger också bara till ägare på resurser som personen eller teamet den har getts till äger, så det första teamet kan inte göras till ägare av det andra teamets incidenter för att komma runt detta. En anpassad rolls behörighet med omfattningen Ägda når det som varje team som har fått rollen äger.

**Etiketter** är den mer manuella varianten av samma idé: märk resurser och ge sedan behörigheter som är begränsade till de märkningarna.

En uppgift som bara de som får ändra en resurs kan läsa, till exempel en monitors hemliga nycklar, en Runners nyckel, ett arbetsflödes webhook-URL eller en nätverksenhets SNMP-autentiseringsuppgifter, följer också etiketterna. Med `Viewer` för hela projektet och `ProjectMember` begränsad till etiketten Production öppnar du alla monitorer, och ser de hemliga nycklarna bara för monitorerna med etiketten Production. Ett filter på en sådan uppgift når bara de resurser där du får se den, och sortering efter den nekas: en lista erbjuder inte att sortera efter den, och (i) bredvid dess namn säger varför. I ett redigeringsformulär är en sådan uppgift som du inte får se på den här resursen tom från början, och lämnar du den tom behålls det som är sparat. Detsamma gäller när OneUptime listar resurser från alla dina projekt, varje projekt efter dina behörigheter där, och när en uppgift läses genom en annan resurs, till exempel den rapport som en sond för om sin SNMP-trapmottagare och som en nätverksenhets **Översikt** visar: du ser den bara där din behörighet att läsa den når.

**En detalj om en resurs som visas på en annan följer den förstas behörigheter.** Ett datalagers känslighet, exponering och riskpoäng, som dess tabeller, problem, fynd, åtkomster och skanningar visar, läses bara där du får läsa dem på själva datalagret: med en behörighet som är begränsad till vissa etiketter, på de datalager som har en av dem; med omfattningen Ägda, på de datalager som du eller dina team äger; och aldrig på ett datalager med en etikett som en blockering tar bort. Detsamma gäller varje sådan detalj, till exempel en skannings antal på de fynd den kontrollerade, ett molnkontos ID på dess datalager och en playbook-körnings status på de blockeringar den gjorde, som du bara läser när du får läsa det säkerhetsärende den kördes för. På andra ställen lämnas detaljen tom och visas aldrig som något den inte är. Att filtrera en lista på en sådan detalj, till exempel tabeller på deras datalagers riskpoäng, hittar bara de resurser där du får läsa den, och att sortera på den nekas så länge listan innehåller en där du inte får det.

**Dashboard låser det som din behörighet inte når, och säger varför.** På en resurs utanför den är **Redigera** och **Ta bort** låsta, med besked om vilka etiketter din behörighet är begränsad till, att den är begränsad till de resurser som du eller dina team äger, eller båda. Detsamma gäller det som hör till resursen, till exempel dess ägare: på en monitor utanför dina etiketter, eller en som varken du eller dina team äger när din behörighet har omfattningen Ägda, är **Lägg till ägare** låst och ägare kan inte tas bort. Det som hör till en monitor men också nämner en annan resurs med egna etiketter, till exempel de sonder som kontrollerar den, eller en statussidas monitorer, låses efter bådas etiketter: en behörighet som är begränsad till etiketter når det genom vilken som helst av dem, och en blockering med etiketter tar bort det genom vilken som helst av dem. Så en sonds **Ta bort** är låst när varken monitorn eller sonden har en etikett som din behörighet är begränsad till, med besked om det, och när någon av dem har en etikett som en blockering tar bort, med besked om vilken. Att lägga till en avgörs när du sparar, eftersom sonden väljs i formuläret, och detsamma gäller en rad som nämner en resurs som du inte får läsa. För att veta om du äger en resurs frågar dess sida OneUptime en gång vem som äger den, och erbjuder de knappar som svaret avgör först när det har kommit; en lista frågar en gång för raderna på skärmen. Listor låser varje rad på samma sätt, och tar du bort flera rader på en gång utelämnas de som du inte får ta bort, med besked om varför.

**Att agera på hela projektet kräver en behörighet som når det.** En regels **Kör nu** tillämpar regeln på alla resurser i projektet, och ett nätverks regler för platstilldelning, enhetsetiketter och automatisk import på alla nätverksenheter eller skanningar, så det kräver behörigheter med omfattning över alla resurser i projektet: en behörighet som är begränsad till etiketter eller till ägda resurser räcker inte, och en blockering med etiketter på resurserna som en körning ändrar avvisar körningen, eftersom den också skulle ändra resurserna med de etiketterna. En global användaråsidosättning gäller för varje jourpolicy, så att lägga till eller ta bort en kräver på samma sätt behörigheten för åsidosättningar med omfattning över alla resurser i projektet; ett team med omfattning över det som teamet äger, eller över några etiketter, lägger till åsidosättningar på de schemana och policyerna. Se [Vem som får lägga till åsidosättningar](/docs/on-call/user-overrides#vem-som-får-lägga-till-åsidosättningar). En helgdagskalender delas av hela projektet, så att skapa, redigera eller ta bort en, eller en helgdag i den, kräver också behörigheten för jourscheman med omfattning över alla resurser i projektet; ett team med snävare omfattning väljer fortfarande en kalender till lagren i sina egna scheman. Se [Helgdagar](/docs/on-call/schedules#helgdagar).

Vissa roller gäller per definition hela projektet och erbjuder ingen omfattning alls, eftersom en avgränsning vore meningslös — "Faktureringsadministratör, men bara för den fakturering jag äger" beskriver ingenting:

{{PERMISSION_SCOPE_EXEMPT_ROLES}}

## Ägare

En ägare är en användare eller ett team som är kopplat till en viss resurs. De flesta resurser som representerar något du driver — monitorer, incidenter, larm, underhållshändelser, jourpolicyer, instrumentpaneler, tjänster, statussidor, arbetsflöden, runbooks och SLO:er — har en flik **Ägare**.

Ägare har två uppgifter:

1. **Avisering.** Ägare är de som OneUptime meddelar när något händer med resursen — en monitor går ned, en incident skapas, ett SLO börjar förbruka sin felbudget.
2. **Åtkomst, när du ber om det.** Ägarskap är det som behörighetsomfattningen `Owned` (Ägda) löses mot. En användare matchar om hen personligen är ägare, eller om något av hens team är ägare.

Ägarskap i sig ger ingenting. Att äga en monitor ger inte rätt att redigera den om inte något av dina team också har en monitorbehörighet. Ägarskap smalnar av åtkomst; det vidgar den aldrig.

Vem som äger en resurs läses genom resursen. Ägarna till en monitor eller till någon annan resurs visas, läses, läggs till och tas bort bara av någon som får läsa resursen, och en behörighet för enbart ägare når inte ägarna till någon resurs som du inte får läsa. Att lägga till och ta bort ägare håller sig också till omfattningen av den behörighet som tillåter det: med omfattningen `Owned` når den bara de resurser som du eller något av dina team redan äger, hur många fler du än får läsa, så att du får läsa en monitor låter dig inte göra dig själv till dess ägare. En ägare läggs till eller tas bort, men flyttas aldrig till en annan resurs.

### Ägare av team

Ett team har också ägare: de personer och team som tar hand om det. De visas på teamets sida och i teamlistan och läggs till och tas bort med **Edit Team**. Teamen **Owners** och **Admin**, som ingår i alla projekt, har inga. För att lägga till eller ta bort ägare för flera team på en gång markerar du dem i teamlistan och väljer **Lägg till ägare** eller **Ta bort ägare** under **Massåtgärder**; **Owners** och **Admin** hoppas över.

Sex teambehörigheter kan begränsas till omfattningen Ägda: **Create Team**, **Edit Team**, **Delete Team**, **Invite New Members**, **Remove Team Members** och **Edit Team Permissions**. Med omfattningen Ägda når var och en bara de team som du, eller teamet den har getts till, äger, med deras medlemmar, behörigheter, anpassade roller och efterlevnadsinställningar. Den som skapar ett team med **Create Team** med omfattningen Ägda blir dess första ägare. Läsning av team begränsas aldrig: ett team väljs överallt som ägare, som jourhavande och som mottagare, så alla som får läsa team ser varje team, vilka som är med i det och vad det får göra.

Det finns två sätt att låta personer ta hand om sina egna team. Gör ett team till sin egen ägare och ge det **Invite New Members** och **Remove Team Members** med omfattningen Ägda: dess medlemmar bjuder då in personer till teamet och tar bort dem. Eller lägg till personer som ägare av sina team och ge teamet **Members** samma två behörigheter med omfattningen Ägda: varje person tar då hand om de team personen äger. Att bjuda in någon ger personen teamets behörigheter, och du kan bara lämna vidare behörigheter som du själv har: en medlem i ett team har dess behörigheter genom teamet och kan därför bjuda in personer till det, om inte en blockering tar ifrån medlemmen en del av de behörigheterna.

**Edit Team Permissions** med omfattningen Ägda ger behörigheter och anpassade roller bara till de team den når, och tar bara bort dem där; som överallt kan du bara ge det du själv har och som ingen blockering tar ifrån dig. Den ändrar aldrig själva en anpassad roll: en anpassad roll kan ges till vilket team som helst, så att ändra den kräver **Edit Team Permissions** för hela projektet.

## Etiketter

Etiketter är projektövergripande märkningar som du sätter på resurser. De har två syften: filtrering och gruppering i instrumentpanelen, och begränsning av behörigheter som beskrivs ovan.

En etikettbegränsning är uppfylld om resursen bär **minst en** av behörighetens etiketter. En resurs helt utan etiketter uppfyller ingen etikettbegränsad behörighet.

En post utan egna etiketter, till exempel en anteckning på en incident, ett meddelande på en statussida eller en AI-insikt om en tjänst eller en värd, bär etiketterna från de poster den hör till eller handlar om. En behörighet som är begränsad till etiketter når den när någon av de posterna bär någon av behörighetens etiketter, och en blockering med etiketter tar bort den när någon av dem bär en blockerad etikett, vid läsning, ändring och borttagning lika. En post som inte handlar om någon av dem, till exempel en AI-insikt om projektet som helhet, hör till projektet: en etikettbegränsning avgränsar den inte, och en blockering med etiketter tar inte bort den. Etiketterna från en borttagen statussida sitter kvar på dess meddelanden: en blockering med någon av de etiketterna tar fortfarande bort dem, även efter att de har lagts på andra sidor. En AI-insikt som inte säger vad den handlar om läses bara av dem som får läsa alla insikter.

Var du hittar det: **Projektinställningar > Grundläggande > Etiketter**. En ny etiketts färg är redan vald när dess formulär öppnas, en färg som etiketterna på sidan ännu inte använder; välj en annan om du vill. På OneUptime Cloud kräver det Growth-planen att skapa och ändra etiketter.

## Telemetri

Loggar, spår, mätvärden, undantag, profiler och sessionsuppspelningar hör till resursen som skickade dem: en tjänst, en värd, ett Kubernetes-kluster, en monitor, en RUM-applikation och liknande. En telemetribehörighet läser så långt som dess omfattning når:

- **Alla resurser** läser telemetrin från alla resurser i projektet.
- **Ägda** läser telemetrin från de resurser som du eller något av dina team äger, och telemetri som inte nämner någon resurs.
- **Etiketter** läser telemetrin från de resurser som bär någon av behörighetens etiketter.

En blockering med etiketter på en telemetribehörighet utelämnar telemetrin från de resurser som bär de etiketterna, oavsett vad du annars har. Det gäller överallt där telemetri läses: utforskarna med sina diagram, filter och attributlistor, exporter, sessionsuppspelningar och det som AI-assistenten läser åt dig. Det gäller även efter att en resurs har tagits bort, så länge dess telemetri sparas. Ägda och Etiketter läser inte längre telemetrin från en borttagen resurs. Listan över mätvärdesnamn visar de mätvärden som en tjänst du får läsa rapporterar, och de mätvärden som ingen tjänst rapporterar, till exempel värd- och klustermätvärden. Får du också läsa telemetri från andra slags resurser, till exempel värdar eller kluster, visar den alla mätvärdesnamn.

Borttagning av telemetri håller sig till samma resurser: en borttagning når raderna från de resurser som både din behörighet att läsa signalen och din behörighet att ta bort den når, utom de som en blockering med etiketter på någon av dem tar bort, och den görs i ett projekt i taget.

Monitorloggar, SLO-historik, nätverksflöden och kostnadsfördelningar för Kubernetes läses på samma sätt, genom den monitor, det SLO, den nätverksenhet eller det kluster de hör till: Ägda och Etiketter når raderna för de poster du får läsa, och en blockering med etiketter utelämnar raderna för de poster som bär de etiketterna. Granskningsloggen och hotunderrättelseindikatorerna läses i hela projektet av den som får läsa dem.

## API-nycklar

API-nycklar får behörigheter direkt, på själva nyckeln, eller genom de anpassade roller de får — de hör inte till team och påverkas inte av teammedlemskap.

- Tilldela samma granulära behörigheter, roller och anpassade roller som du skulle ge ett team.
- Nycklar stöder **blockerade behörigheter** och **etikettbegränsningar**, på samma sätt som team.
- Nycklar stöder **inte** omfattningen Ägda. Ägarskap löses mot en användare, och en nyckel är ingen användare, så ge nycklar den åtkomst de behöver uttryckligen. En anpassad rolls behörighet med omfattningen Ägda ger en nyckel ingenting.

**Att skapa en nyckel** frågar efter ett namn och nyckelns **Åtkomst**:

| Åtkomst | Vad nyckeln får göra |
| --- | --- |
| Projektadministratör | Skapa, ändra och ta bort allt i projektet, även dess inställningar. Inte fakturering, och inte radering av projektet. |
| Projektmedlem | Skapa, ändra och ta bort monitorer, incidenter, statussidor och projektets övriga resurser, som en projektmedlem kan. |
| Tittare | Läsa allt i projektet och inte ändra något. |
| En anpassad roll | Allt som rollen tillåter, utom det som den begränsar till resurser som någon äger. Visas när ditt projekt har en som du skulle kunna ge. |
| Välj behörigheter senare | Inget ännu. Valt från början. |

:::steps
1. Öppna **Projektinställningar > Avancerad > API-nycklar** och klicka på **Skapa API-nyckel**. På OneUptime Cloud kräver API-nycklar Growth-planen.
2. Skriv in nyckelns **Namn** och välj dess **Åtkomst**. Beskrivningen och utgångsdatumet finns under **Fler fält**; en nyckel går ut ett år efter dagen den skapas, om du inte väljer ett annat datum, och det hopfällda avsnittet säger det.
3. Skapa nyckeln. OneUptime visar den en gång, i en dialogruta: kopiera den där. Sedan öppnas dess sida.
:::

Rollen du väljer blir nyckelns första behörighet så snart nyckeln finns, precis som om du hade lagt till den på nyckelns sida. Du erbjuds bara de roller du själv har — en nyckel kan aldrig få mer än personen som ger den har — och den som får skapa nycklar men inte ändra vad de får göra tillfrågas inte.

På en nyckels sida visar **Anpassade roller**, under **Fler inställningar**, nyckelns anpassade roller så snart ditt projekt har en, och **Lägg till anpassad roll** ger den en till. **Lägg till roll** lägger till en roll från samma lista som ett teams flik Behörigheter erbjuder, och **Lägg till behörighet** (i kortets meny **⋯**) lägger till en enskild granulär behörighet. **Blockera behörigheter** finns under **Fler inställningar** längst ned på sidan, vars hopfällda rubrik visar hur många nyckeln har.

> [!TIP]
> Ge varje integration en egen nyckel med den smalaste uppsättning behörigheter som fungerar, så att du kan återkalla en utan att störa de andra.

## Så avgör OneUptime om en begäran är tillåten

För en inloggad användare, i ordning:

```mermaid title="Så avgörs en begäran"
flowchart TB
    Request["En begäran"]
    Teams["Dina team i det här projektet<br/>(bara accepterade inbjudningar)"]
    Block{"En blockering utan etiketter<br/>på den här operationen?"}
    Allow{"En behörighet<br/>som tillåter den?"}
    Scope["Smalna av till dess omfattning:<br/>Alla, Ägda eller Etiketter"]
    LabelBlocks["Utelämna posterna som en<br/>blockering med etiketter tar bort"]
    Read["Håll ändringar och borttagningar<br/>till det du får läsa"]
    Refused["Avvisad"]
    Allowed["Tillåten, på de<br/>återstående posterna"]
    Request --> Teams --> Block
    Block -->|"ja"| Refused
    Block -->|"nej"| Allow
    Allow -->|"nej"| Refused
    Allow -->|"ja"| Scope --> LabelBlocks --> Read --> Allowed
```

1. Hitta de team användaren tillhör i det här projektet — bara accepterade inbjudningar räknas. En begäran når bara posterna i det här projektet: en post i ett annat projekt, angiven med sitt id eller i ett filter, behandlas som om den inte fanns.
2. Samla alla behörighetsrader från dessa team — tillåtna och blockerade, var och en med etiketter och omfattning.
3. Kontrollera blockeringslistan först. En blockering utan etiketter på någon behörighet som måltabellen accepterar för den här operationen avvisar begäran direkt, oavsett vilket team den är satt på.
4. Kontrollera tillåtelselistan. Begäran behöver minst en behörighet som måltabellen accepterar för den här operationen. För en driftresurs — en monitor, en incident, en instrumentpanel och liknande — räknas även motsvarande **All Operational Resources**-behörighet (Create, Read, Edit eller Delete), om den inte själv är blockerad.
5. Tillämpa omfattningen. Tilldelningar med omfattningen Ägda smalnar av frågan till ägda resurser; etikettbaserade smalnar av till matchande etiketter. Är någon annan tilldelning för samma operation bredare vinner den bredare. En tilldelning med omfattningen Ägda och en etikettbaserad tilldelning för samma operation, till exempel på två team, når sina resurser tillsammans: de resurser som bär någon av etiketterna och de resurser som du eller den ägda tilldelningens team äger. En post utan egna etiketter, till exempel en anteckning på en incident, matchar en etikettbaserad tilldelning när någon av posterna den hör till bär någon av tilldelningens etiketter. Poster som läses genom en sådan post följer den: anteckningarna på ett säkerhetsärende nås när incidenten som ärendet nämner bär någon av tilldelningens etiketter. En **All Operational Resources**-behörighet som är begränsad till etiketter smalnar av på samma sätt: den når de driftsresurser som bär någon av dess etiketter, som resursens egen behörighet begränsad till samma etiketter skulle göra. Ett skapande avgränsas på samma sätt: en behörighet att skapa statussidor som är begränsad till etiketter skapar bara statussidor som bär någon av dess etiketter, och en behörighet att skapa anteckningar på incidenter som är begränsad till etiketter lägger bara till anteckningar på incidenter som bär någon av dem, om inte en annan behörighet för skapandet når hela projektet; ett skapande utanför dem avvisas med ett meddelande som nämner de tillåtna etiketterna. En behörighet att skapa med omfattningen Ägda skapar en resurs med egna ägare, till exempel en monitor eller en statussida, bara för en person, som blir dess ägare, och en anteckning bara på en incident som du eller något av dina team äger. En ändring av de etiketter en post bär avgränsas på samma sätt: med en behörighet att ändra den som är begränsad till etiketter behåller posten minst en av dem, om inte en annan behörighet att ändra den når hela projektet, och en ändring som tar bort den sista av dem avvisas med ett meddelande som nämner de tillåtna etiketterna. När din behörighet att skapa en typ av post bara når det du äger görs du till ägare av det du skapar innan något annat händer med det, och om det inte går avvisas skapandet utan att något blir kvar. En privat incident, ett privat larm eller en privat episod smalnas av ytterligare: bara behörigheterna för de team som äger den når den, utöver varje behörighet för en person som anges som dess ägare. Se [Privata incidenter, larm och episoder](/docs/permissions/index#privata-incidenter-larm-och-episoder).
6. Tillämpa etikettblockeringar. En blockering med etiketter avvisar begäran om målresursen bär någon av dem. En blockering med etiketter på en **All Operational Resources**-behörighet tar bort resurserna som bär de etiketterna från det som behörigheten ger. När en post inte har egna etiketter, till exempel en anteckning på en incident eller ett meddelande på en statussida, utelämnar en blockering med etiketter posten vid läsning, ändring och borttagning om en post som den hör till bär någon av de etiketterna. En lista med poster från alla dina projekt på en gång, till exempel incidenterna på din startsida, avgränsar varje projekts poster med dina blockeringar och tilldelningar i det projektet. En blockering med etiketter på en behörighet att skapa avvisar en ny post som bär någon av dess etiketter eller, för en post utan egna etiketter, hör till en post som bär någon av dem. En blockering med etiketter på en behörighet att ändra hindrar dig från att ge en post någon av dess etiketter eller, för en post utan egna etiketter, från att peka den mot en post som bär någon av dem.
7. Håll ändringar och borttagningar till det du får läsa. En ändring eller borttagning avgränsas av dina läsbehörigheter såväl som av behörigheten för ändringen: en post du inte får läsa — utanför dina etiketter eller ägare, eller med en etikett som en blockering av läsning tar bort — är inte en som du får ändra eller ta bort, och en blockering utan etiketter av läsning av en sorts post tar också bort ändring och borttagning av den. En post som läses genom en annan, till exempel en anteckning på en incident eller ett meddelande på en statussida, nås bara genom en post du får läsa: utan behörighet att läsa incidenter når en behörighet för anteckningar ingen anteckning, en blockering med etiketter av läsning av incidenter utelämnar anteckningarna på de incidenter som bär dem, och när din behörighet att läsa incidenter har omfattningen Ägda når en behörighet för anteckningar bara anteckningarna på de incidenter som du eller något av dina team äger. En sådan post skapas också bara under en post du får läsa: en anteckning bara på en incident du får läsa, och ett meddelande bara på statussidor du får läsa, var och en av dem; att ange en post som du inte får läsa avvisas som om den inte fanns. Med en behörighet som har omfattningen Ägda läggs ett meddelande bara på statussidor som du eller något av dina team äger, var och en av dem. Med en sådan behörighet måste en länk mellan två nätverksenheter eller två platser ha minst en ände som du eller något av dina team äger. En ändring följer samma regel: en post som flyttas under en annan, till exempel ett meddelande som läggs på en annan statussida, hamnar bara under en post du får läsa, och det den redan hör under förblir som det är. De poster som ett skapande eller en ändring listar, till exempel monitorerna för en incident eller tjänsterna för ett larm, håller sig till din behörighet att läsa dem när du har en, och alltid till en blockering med etiketter av läsning av dem: en post utanför dem avvisas som om den inte fanns, medan en post som listan redan har står kvar. Den enda post som ett skapande eller en ändring anger i ett eget fält, till exempel monitorn för ett larm eller monitorn som en statussida visar, följer samma regel, och det gör även de poster som en mall fyller i, till exempel monitorerna och statussidorna som en incidentmall lägger till en incident som deklareras utifrån den; OneUptimes globala sonder och AI-agenter förblir öppna för alla projekt. En ändring eller borttagning av en post, angiven med sitt ID, som inte når något besvaras som om posten inte fanns (`404`) när du inte får läsa den, och avvisas när du får läsa den men inte ändra den. En läsning av en post med dess ID besvaras med `404` på samma sätt när posten inte finns eller du inte får läsa den.

Varje fält i en post läses med postens egen läsbehörighet: en behörighet för en annan sorts post öppnar det aldrig. Vissa fält är avsiktligt snävare. Hemligheter läses bara av personer som får redigera eller administrera posten de hör till, till exempel en monitors nycklar för inkommande förfrågningar och inkommande e-post och dess serveragentnyckel, eller ett arbetsflödes webhook- och e-postnycklar. Att titta på inspelningen av en sessionsuppspelning kräver **Watch Session Replays**, inte bara **List Session Replays**. Telemetri läses signal för signal: **Read Logs** läser loggar, **Read Traces** läser spår och **Read Metrics** läser mätvärden, mätvärdesdiagram inräknade.

Fält följer samma regel. En blockering utan etiketter på ett fälts behörighet tar bort fältet, och för en driftresurs öppnar motsvarande **All Operational Resources**-behörighet varje fält som alla som får läsa eller ändra posten får öppna — men inte ett fält som är avsiktligt snävare, som en hemlig nyckel.

En inställning som innehåller inloggningsuppgifter anges bara av någon som får läsa den. Ett skapande eller en ändring anger en SMTP-server, en leverantör för samtal och SMS, SNMP-inloggningsuppgifter, en videosamtalsanslutning, en API-nyckel eller en extern MCP-server – som SMTP-servern en statussida skickar e-post med – bara när du får läsa den sortens inställning; en som du inte får läsa avvisas som om den inte fanns, medan en post behåller den den redan anger. Att söka efter nummer att köpa hos en leverantör för samtal och SMS, eller visa numren den äger, kräver samma läsbehörighet. Ett arbetsflödessteg agerar som en Projektadministratör men får aldrig låna läsbehörigheten för en inställning som innehåller inloggningsuppgifter: det anger ingen av dem; det måste en person som får läsa dem göra.

Samma regel avgör allt annat som frågar om du har en behörighet: åtgärder som inte är en enkel läsning eller skrivning — att lägga till SMS-, samtals- eller AI-kredit, betala en faktura eller testa en aviseringsregel — och knapparna som OneUptime visar. En knapp du inte får använda visas låst och säger varför; är en blockering i ett av dina team orsaken, namnger den den blockerade behörigheten.

Liveuppdateringar följer samma regel. När en post skapas, ändras eller tas bort meddelar OneUptime de öppna sidorna hos de personer som får läsa posten, och ingen annan. Det som begränsar vad du får läsa begränsar också dina liveuppdateringar: etiketter, ägare, en blockering med etiketter, en privat incident eller någon annans AI-konversation. När en ändring tar ifrån dig åtkomsten till en post, till exempel när den görs privat, meddelas även dina öppna sidor, så att de slutar visa den. En ändring av dina behörigheter, en blockering eller att du inte längre är master admin når dina öppna sidor direkt.

Liveuppdateringar upphör också med inloggningen som startade dem. När du loggar ut, byter lösenord eller blir blockerad stoppas liveuppdateringarna på dina öppna sidor direkt. En öppen sida förnyar sin inloggning var 15:e minut och fortsätter sedan med sina liveuppdateringar; om inloggningen inte kan förnyas skickar den dig till inloggningssidan. Ett projekt som kräver SSO skickar liveuppdateringar bara till sidor som är inloggade med SSO, precis som med allt annat.

Varje inloggad användare har dessutom en liten uppsättning automatiska behörigheter som täcker sådant som att läsa sin egen profil och sina egna aviseringsregler. Det är inga administratörsbehörigheter och de ger inte åtkomst till någon annans data.

Upplösta behörigheter cachas per användare och projekt och uppdateras när teammedlemskap eller teambehörigheter ändras. Om du ändrar behörigheter och en användare inte ser ändringen direkt, be hen ladda om.

### Privata incidenter, larm och episoder

En incident, ett larm eller en episod som är markerad som privat kan bara ses av sina ägare — de personer som anges som ägare och medlemmarna i ägarteamen som har accepterat sin inbjudan — och av Projektägare och Projektadministratörer.

En sådan post ändras bara med behörigheterna för de team som äger den och för de personer som anges som dess ägare. Den som anges som ägare agerar på den med alla behörigheter hen har. Alla andra agerar bara på den med behörigheterna för sina team som äger den, var och en med sin egen omfattning och sina egna etiketter: ett annat teams behörighet når ingen privat post som det teamet inte äger. Det gäller allt som görs med posten och det som hör till den — att redigera den, ändra dess tillstånd, dess anteckningar, ägare, roller, etiketter, länkade larm, episodmedlemmar och samtal, och att ta bort den — från instrumentpanelen, API:et, massåtgärder, Slack, Microsoft Teams eller OneUptime AI. Projektägare och Projektadministratörer ändrar varje privat post, och en API-nyckel gör det bara med `ProjectOwner` eller `ProjectAdmin`.

| Någon i team 1 och team 2 | En privat incident som team 2 äger | En offentlig incident som team 2 äger |
| --- | --- | --- |
| Team 1 har `ProjectMember`, team 2 har `Viewer` | Ser den och ändrar ingenting | Ändrar den via team 1 |
| Team 1 har `IncidentMember` med omfattningen Ägda, team 2 har `Viewer` | Ser den och ändrar ingenting | Ser den och ändrar ingenting |
| Team 2 har också `IncidentMember` | Ändrar den via team 2 | Ändrar den via vilket som helst av teamen |

Ett team som äger privata poster men inte har några behörigheter, ett team som bara används för att samla personer, låter sina medlemmar se dem och ändra ingen av dem. På en privat posts sida är en ändring som personens team som äger den inte får göra låst och säger varför. För att tillåta den ger du ett team som äger den behörigheten, gör ett team med behörigheten till ägare eller gör personen till ägare.

Det som görs med anledning av en privat post följer samma regel: att kalla in någon om den (**Kör jourpolicy**, **Larma nu** och inkallning från Slack, Microsoft Teams, Mattermost eller OneUptime AI), att starta en runbook för den eller föra den körningen vidare, och att godkänna, provköra eller avvisa en rättning som OneUptime AI föreslagit för den. Var och en kräver sin egen behörighet, till exempel att kalla in via jourpolicyer eller att starta runbook-körningar, och på en privat post lånar bara de team som äger den ut den, utöver de personer som anges som dess ägare. Alla andra nekas med orsaken, och ingenting kallas in, körs eller ändras.

Det som görs och skickas med anledning av en privat post läses bara av dem som får läsa posten: dess körningar av jourpolicyer, dess runbook-körningar, de rättningar som föreslagits för den, och loggarna över de e-postmeddelanden, sms, samtal, push-aviseringar, chattmeddelanden, webhooks och AI-förfrågningar som OneUptime skickat om den. De som kallas in om den ser fortfarande sin inkallning.

När en privat post tas bort tas allt detta bort med den, hur den än tas bort: en i taget eller många på en gång, från instrumentpanelen, API:et, Terraform eller MCP, genom lagringstiden för lösta poster eller tillsammans med dess projekt. Runbook-körningar och rättningar tas bort med den incident eller det larm de är kopplade till, privat eller inte.

De kommandon som en Runner körde för en runbook-körning eller en rättning, med det de skrev ut, läses bara av dem som får läsa körningen eller rättningen. De tas bort med körningen. Kommandona för en borttagen rättning finns kvar, som en uppgift om vad som kördes på din infrastruktur, och bara Projektägare och Projektadministratörer läser dem. De kommandon som OneUptime AI körde för sitt eget arbete följer det arbetet. De från en chatt, i Fråga AI eller i en incidents eller ett larms AI-konversation, läses bara av personen som frågade, inte av Projektägare eller Projektadministratörer, och av ingen när chatten har tagits bort. De från en utredning läses av dem som får läsa incidenten eller larmet den utredde, och när den posten har tagits bort, bara av Projektägare och Projektadministratörer. En API-nyckel läser ingen chatts kommandon.

Det arbete OneUptime AI gör i din kod följer också en privat incident eller ett privat larm. Code-uppgifterna som startats från dess utredning eller från en av dess rättningar, svaren på dem och de pull requests de har öppnat läses bara av dem som får läsa posten, i Codes listor, filter, sökningar och antal precis som på en uppgifts egen sida, och när posten har tagits bort, bara av Projektägare och Projektadministratörer. Att öppna en pull request från en privat post, med **Öppna pull request med rättning**, med **Öppna en pull request till koden** under en av dess rättningar eller för en av åtgärdspunkterna i dess efteranalys, kräver detsamma som att godkänna dess rättningar, genom de team som äger den, utöver de personer som anges som dess ägare. Alla andra nekas med orsaken, och på postens sida är de knapparna låsta och talar om varför. Alla med åtkomst till repositoriet läser pull requesten, så en om en privat post säger vad ändringen gör och ingenting om posten, varken dess titel eller utredningens analys. En Runner från före den här ändringen får inte en sådan rättning, och uppgiften misslyckas med beskedet att uppdatera Runnern.

Arbete som bara innehåller en privat incident eller ett privat larm följer den också: en Code-uppgift som någon bad om med posten som kontext eller lade till den i ett svar, uppgiften för en åtgärdspunkt från en efteranalys, och en pull request som OneUptime AI öppnade från postens AI-konversation eller från Fråga AI om den. Var och en läses bara av dem som får läsa alla poster den innehåller, och när en av dem har tagits bort, bara av Projektägare och Projektadministratörer. Begäran för en åtgärdspunkt i en privat incident nämner incidenten bara med dess nummer och ber OneUptime AI att hålla den utanför pull requesten.

Det som OneUptime AI har sparat, eller som ett svar senare lade till en privat post i, följer posten som den är nu:

- En pull requests produktionsgranskning visar, räknar och nämner bara de incidenter du får läsa nu. OneUptime AI:s punkter om de andra utelämnas. Kommentaren som redan finns på pull requesten står kvar som den var.
- En pull request som OneUptime AI öppnar från en chatt innehåller också de incidenter och larm som chatten öppnade en i taget, och de från en lista vars titel pull requesten citerar.
- Ett undantags korrigering, en undersöknings korrigerings-pull request, en traces prestandakorrigering, en korrigerings pull request till koden och den korrigering som pågår för en AI-insikt eller en funktion i Profiler säger att en uppgift är dold när den innehåller en privat incident eller ett privat larm som du inte kan öppna. De visar varken dess förlopp eller dess pull request.

En post som nämner en privat post utan att vara en del av den, till exempel ett Data Security-problem, ett säkerhetsärende, en formulärinsändning, en sessionsinspelning eller ett offentligt larm eller en offentlig incident i en privat episod, läses som tidigare. Bara de som får läsa den privata posten ser dess titel och övriga fält där: för alla andra hittar ett filter på dem den inte, och en lista som nämner den kan inte sorteras efter dem.

Arbetsflöden agerar inte på privata poster. Stegen i ett arbetsflöde agerar som Projektadministratör, men får aldrig låna dess insyn i privata incidenter, larm och episoder: de hittar inga, ändrar inga och lägger inte till något till en, och ett arbetsflöde startar inte på en sådan post eller på något som hör till den. Se [Vad arbetsflödessteg får göra](/docs/workflows/configuration#vad-arbetsflödessteg-får-göra).

### Regler som tillhör team

En jourregel för incidenter eller larm, en jourregel för episoder, en ägarregel för incidenter och en aviseringsregel för Slack eller Microsoft Teams kan tillhöra team. En regel som inget team äger tillhör projektet: alla vars behörigheter låter dem ändra regler av det slaget kan ändra den. En regel som team äger ändras och tas bort bara med behörigheterna för de team som äger den, och av Projektägare och Projektadministratörer. Alla som får läsa regler läser den fortfarande och ser vilka team som äger den.

Välj teamen i regelns formulär, i **Ansvariga team** under **Fler fält**. Det kräver regeltypens behörighet för ansvariga team, till exempel `CreateIncidentOnCallRuleOwningTeam`, som Projektägare och Projektadministratörer har. Att lägga till eller ta bort en regels team ändrar regeln, så när team äger en regel är det bara de teamen och Projektägare och Projektadministratörer som ändrar vem som äger den. I en lista över regler är en regel som bara andra team äger skrivskyddad för dig: dess åtgärder för att redigera och ta bort är låsta och nämner de team som äger den.

Varje teams behörighet når de regler som teamet äger. Den som är med i två team, där det ena får redigera jourregler och det andra bara läsa dem, redigerar alla regler som inget team äger och det första teamets regler, och läser bara de regler som bara det andra teamet äger. En API-nyckel ändrar en regel som team äger bara med `ProjectOwner` eller `ProjectAdmin`; ett arbetsflödessteg agerar som Projektadministratör. Via API:et och Terraform är en regels ansvariga team egna poster, till exempel `oneuptime_incident_on_call_rule_owning_team`.

## Recept

**Ett team som bara tittar.** Skapa teamet med **Tittare** under **Åtkomst**. För bara vissa områden väljer du **Välj behörigheter senare** och lägger till de områdesvisa `*Viewer`-rollerna som teamet ska se.

**Jouringenjörer som sköter sina egna tjänster.** Ge teamet `MonitorAdmin`, `IncidentMember` och `OnCallMember` med omfattningen **Ägda**, och lägg sedan till teamet som ägare av monitorerna, jourpolicyerna och jourschemana det driver. Det som dess personer skapar med dessa behörigheter äger de redan.

**Konsulter som hålls borta från produktion.** Ge teamet de roller det behöver med omfattningen **Alla**, och lägg sedan till en **blockerad behörighet** (under **Fler inställningar** på teamets sida Behörigheter) för de känsliga förmågorna, begränsad till etiketten `Production`.

**En CI-pipeline som bara rapporterar driftsättningar.** Skapa en API-nyckel med **Välj behörigheter senare**, och lägg sedan bara till de granulära behörigheter den behöver på dess sida — inga roller.

**Någon som inte ska ändra faktureringen eller se fakturor.** Ge hen `ProjectMember`, inte `ProjectAdmin`: en Projektadministratör kan inte ändra planen, betalningsmetoderna eller saldona, men läser och laddar ned fakturor. För att låta någon läsa faktureringssidorna utan att ändra något, ge hen `BillingViewer`.

När åtkomsten inte är som du väntar dig:

:::details Någon kan inte se eller ändra något som hen borde kunna
Kontrollera att hen har accepterat inbjudan: en väntande teammedlem har inga behörigheter. Öppna sedan vart och ett av hens team: en blockering utan etiketter i vilket team som helst tar bort förmågan, och en omfattning **Ägda** eller med etiketter når bara ägda eller etiketterade resurser. En låst knapp nämner behörigheten den kräver, eller blockeringen som avvisar den. För en privat incident, ett privat larm eller en privat episod räknas bara behörigheterna för de team som äger den och för de personer som anges som dess ägare: se [Privata incidenter, larm och episoder](/docs/permissions/index#privata-incidenter-larm-och-episoder).
:::

:::details Någon får göra mer än du väntar dig
Hens åtkomst är unionen av alla team hen är med i, så leta efter en tillåtelse i varje team, även **Admin** och **Owners**. För att ta bort en förmåga oavsett vad hens team tillåter lägger du till en blockerad behörighet i ett av hens team.
:::

## Nästa steg

:::cards
- [Behörighetsreferens](/docs/permissions/reference): Alla roller och alla granulära behörigheter, genererade från OneUptimes källkod.
- [SSO](/docs/identity/sso): Låt personer logga in med din identitetsleverantör.
- [SCIM](/docs/identity/scim): Skapa användare och teammedlemskap från din identitetsleverantör.
- [API-referens](/docs/api-reference/api-reference): Anropa API:et med en API-nyckel och dess behörigheter.
:::
