# Felbudgetar

Felbudgeten är det driftstopp som ett SLO:s mål tillåter. Ett mål på 99,9 % betyder inte ”gå aldrig ner”: det betyder ”du får vara nere i upp till 43 minuter på 30 dagar, så använd dem klokt”. Den här sidan förklarar hur OneUptime räknar budgeten, hur länge den räcker, hur den kommer tillbaka och vem som får höra om den.

:::cards
- [Hur budgeten beräknas](#hur-budgeten-beräknas): Formeln och budgeten för vanliga mål.
- [Budgetens räckvidd](#budgetens-räckvidd): Hur länge budgeten räcker i nuvarande takt.
- [Hur budgeten återhämtar sig](#hur-budgeten-återhämtar-sig): Rullande fönster och kalendermånader.
- [Aviseringar till ägare](#aviseringar-till-ägare): Vem som får höra när budgeten börjar ta slut.
:::

## Hur budgeten beräknas

Den totala budgeten är den del av fönstret som ditt mål inte lovar:

```text
total budget = (100% − target) × window length
```

| Mål | Fönster på 7 dagar | Fönster på 28 dagar | Fönster på 30 dagar | Fönster på 90 dagar |
| --- | --- | --- | --- | --- |
| 99 % | 1 tim 40 min 48 s | 6 tim 43 min 12 s | 7 tim 12 min | 21 tim 36 min |
| 99,5 % | 50 min 24 s | 3 tim 21 min 36 s | 3 tim 36 min | 10 tim 48 min |
| 99,9 % | 10 min 5 s | 40 min 19 s | 43 min 12 s | 2 tim 9 min 36 s |
| 99,95 % | 5 min 2 s | 20 min 10 s | 21 min 36 s | 1 tim 4 min 48 s |
| 99,99 % | 1 min 0 s | 4 min 2 s | 4 min 19 s | 12 min 58 s |

SLO:ets sida **Inställningar** visar budgeten som målet tillåter bredvid målet, till exempel ”43 min 12 s driftstopp per fönster på 30 dagar”.

### Budgeten för ett SLO med flera monitorer

I läget **Valfri monitor nere** är budgeten `(100% − target) × window`, oavsett hur många monitorer SLO:et mäter: fönstret är en enda tidslinje.

I läget **Genomsnitt av monitorsekunder** räknas budgeten i monitorsekunder, summerade över monitorerna, så den växer med antalet monitorer: ett SLO med tre monitorer på 99,9 % under 30 dagar har ungefär 129 minuters budget i stället för 43. Procentsatserna (SLI, återstående budget, förbrukningstakt) betyder samma sak; bara varaktigheterna ändras.

### Budgeten för en kalendermånad

Ett SLO med kalendermånad har hela månadens budget från första dagen: ett SLO på 99,9 % i en månad med 31 dagar har alla sina 44 min 38 s den 1:a. Budgeten fördelas inte efter hur stor del av månaden som har gått, så ett avbrott på en minut på morgonen den 1:a förbrukar en minut av månadens budget.

### Servicetidens budget

Ett SLO med [servicetid](/docs/slo/introduction#servicetid) har bara en budget för sin servicetid: `(100% − target) × service hours in the window`. Trettio dagar rymmer ungefär 170 timmars servicetid måndag till fredag från 09:00 till 17:00, så ett mål på 99,9 % tillåter ungefär 10 minuters driftstopp i dem, inte 43. Driftstopp utanför dem kostar ingenting. Hur många timmar ett fönster rymmer ändras med dess veckoslut och helgdagar, så **Inställningar** anger budgeten som en andel: ”0,1 % av servicetiden”.

## Återstående budget

Allteftersom driftstoppet ökar visar **Översikt** den återstående budgeten i rutan **Felbudget kvar**:

- som en procentandel av totalen, som också avgör SLO:ets status och fyller stapeln. Stapeln har en markering vid SLO:ets tröskel för riskzon;
- som en varaktighet, till exempel "31 min 4 s kvar av 43 min 12 s".

När budgeten är slut visar rutan **Ingen budget kvar**. När driftstoppet överskrider den visar rutan **Budgeten överskriden** och överskridandet som tid, till exempel "4 d 23 min över budget · 5 min 47 s tillåtet": SLO:et har använt alla 5 minuter och 47 sekunder av sin budget, och 4 dagar och 23 minuter till. Stapeln förblir tom och röd.

Den återstående budgeten lagras som ett tal med tecken för beräkningar och historikdiagram, så där visas en överskriden budget som en negativ procentandel. En starkt negativ procentandel betyder att överskridandet är stort i förhållande till budgeten; det är inte den andel av tiden som tjänsten var nere.

Vilka sekunder som räknas som driftstopp avgörs av SLO:ets driftstoppsstatusar och, för ett SLO med flera monitorer, av dess läge för flera monitorer, båda under **Inställningar** → **Beräkning av driftstopp**. Se [SLO:er – Översikt](/docs/slo/introduction).

## Budgetens räckvidd

Rutan **Budgetens räckvidd** i **Översikt** svarar på ”om det fortsätter så här, när tar budgeten slut?”. Den delar den återstående budgeten med förbrukningstakten under de senaste 60 minuterna:

```text
runway = budget left ÷ (burn rate × (100% − target))
```

| Rutan visar | Vad det betyder |
| --- | --- |
| En varaktighet, som **~2 d 5 tim** | I nuvarande takt tar budgeten slut om ungefär så lång tid. Gul, och röd vid en dag eller mindre. **Under 1 min** betyder mindre än en minut. |
| **Ingen förbrukning** | Ingen budget har förbrukats under de senaste 60 minuterna. |
| **Hållbar** | Bara rullande fönster: räckvidden är minst ett helt fönster, så budgeten förbrukas inte snabbare än gammalt driftstopp faller ur fönstret. I den här takten tar den inte slut. |
| **Räcker till återställningen** | Bara kalendermånader: budgeten nollställs i början av nästa månad innan den tar slut. |
| **Överskriden** | Budgeten är redan förbrukad. Rutan säger hur mycket den har överskridits med. |

För SLO:er med kalendermånad säger rutan också när budgeten nollställs.

Räckvidden är en rak framskrivning. I ett rullande fönster ger gammalt driftstopp som faller ur fönstret tillbaka budget, vilket framskrivningen bortser från: läs den som den kortaste tid du har kvar. Den visas inte före den första utvärderingen, och inte heller för SLO:er i läget **Genomsnitt av monitorsekunder**, vars budget räknas i monitorsekunder och inte i klocktid. För ett SLO med [servicetid](/docs/slo/introduction#servicetid) räknas den i servicetid: 16 timmar är två dagar från 09:00 till 17:00.

## Felbudgetens förbrukning

Diagrammet **Nedbränning av felbudget** i **Översikt** visar den återstående budgeten, i procent, över det aktuella efterlevnadsfönstret:

- En linje vid 0 % markerar var budgeten tar slut, och en streckad linje markerar SLO:ets tröskel för riskzon.
- När SLO:et har en felbudgetpolicy markerar en linje med etikett också tröskeln för varje nivå: se [Felbudgetpolicy](/docs/slo/error-budget-policy).
- För SLO:er med kalendermånad sjunker en svag linje jämnt från en full budget i början av månaden till en tom vid nollställningen. Under den linjen förbrukar månaden sin budget för snabbt.
- En punkt registreras vid varje utvärdering, var 5:e minut, så ett nytt SLO:s diagram är tomt fram till dess första utvärdering.
- Dra över diagrammet för att zooma in på en del av fönstret. Dubbelklicka, eller klicka på **Återställ zoom**, för att se hela fönstret igen.

**Öppna mätvärden** öppnar SLO:ets sida **Mätvärden**, vars flik **Felbudgetens historik** går upp till 400 dagar bakåt. Se [SLO-metriker och -instrumentpaneler](/docs/slo/metrics).

## Hur budgeten återhämtar sig

Hur budgeten kommer tillbaka beror på SLO:ets fönstertyp:

:::tabs
@tab Rolling
Ett rullande fönster tittar alltid lika långt bakåt från nu, så driftstopp faller till slut ur det: ett avbrott slutar räknas exakt ett fönster efter att det inträffade. Ett avbrott på 30 minuter den 1 juni faller ur beräkningen för ett SLO på 30 dagar den 1 juli, och budgeten kommer tillbaka gradvis, allteftersom varje sekund av driftstopp lämnar fönstret, inte allt på en gång.

Återhämtning förtjänas alltså, den schemaläggs inte. Fortsätter små avbrott att komma faller gammalt driftstopp ut medan nytt kommer in, och budgeten står still i stället för att återhämta sig.
@tab Calendar Month
Ett SLO med kalendermånad nollställs vid midnatt den första i varje månad, i sin tidszon. Hela budgeten kommer tillbaka på en gång och föregående månad stängs. Inget förs över från en månad till nästa, i någon riktning: en dålig månad skadar inte nästa, och en bra månad ger den inget extra utrymme.
:::

### Unga SLO:er

Ett SLO med rullande fönster som är yngre än sitt fönster mäts över de data som finns hittills, och dess totala budget växer med dem: ett SLO på 30 dagar som skapades för en vecka sedan har tills vidare en budget för 7 dagar. Tills fönstret är fullt visar **Översikt** hur fullt det är, med en indikator **Fönstret är 23 % fyllt** och samma anteckning i rutan **Felbudget kvar**. Räkna med att siffrorna stabiliseras när fönstret fylls.

## Statusändringar och tröskeln för riskzon

Den återstående budgeten avgör SLO:ets status:

| Status | När |
| --- | --- |
| **Felfri** | Mer budget finns kvar än tröskeln för riskzon. |
| **I riskzonen** | Den återstående budgeten ligger på tröskeln för riskzon eller lägre: 20 % som standard. |
| **Budget förbrukad** | Den återstående budgeten är noll eller lägre. |

Ange tröskeln för riskzon under **Inställningar** → **Mål**.

Rullande fönster återhämtar sig en sekund i taget, så ett SLO nära en gräns skulle kunna hoppa fram och tillbaka mellan två statusar. För att varje statusändring ska betyda något lämnar ett SLO en status först när det tydligt har passerat gränsen:

```mermaid title="Hur statusen följer den återstående budgeten"
stateDiagram-v2
    state "Felfri" as Healthy
    state "At Risk" as AtRisk
    state "Budget Exhausted" as Exhausted
    Healthy --> AtRisk: vid eller under tröskeln
    AtRisk --> Healthy: 5 punkter över tröskeln
    AtRisk --> Exhausted: vid eller under 0 %
    Healthy --> Exhausted: vid eller under 0 %
    Exhausted --> AtRisk: 2 % av budgeten tillbaka
```

Med standardtröskeln på 20 % blir ett SLO i riskzonen felfritt igen vid 25 % återstående budget, och ett SLO med förbrukad budget hamnar i riskzonen igen vid 2 %. Varje statusändring visas i SLO:ets **Feed**, med den SLI, den budget och den förbrukningstakt som förklarar den.

En status säger hur mycket budget som finns kvar, inte vad ditt team gör åt det. För att skriva ned det för varje nivå av återstående budget, till exempel vid tröskeln för riskzon eller när budgeten är förbrukad, ger du SLO:et en [felbudgetpolicy](/docs/slo/error-budget-policy).

## Aviseringar till ägare

När ett SLO går över till **I riskzonen** eller **Budget förbrukad** aviserar OneUptime dess ägare:

- Ägarna är de användare och teammedlemmar på SLO:ets sida **Ägare** som fortfarande är medlemmar i projektet. Ett SLO utan ägare aviserar i stället Projektägare.
- Varje ägare får ett e-postmeddelande som standard, och aviseringen i alla andra kanaler som hen slår på för **SLO-status ändrad** under **Användarinställningar** → **Aviseringsinställningar** → **Övervakning**.
- E-postmeddelandets ämne anger statusen och SLO:et, till exempel `[SLO At Risk] API Availability`.

För att ett SLO nära en gräns inte ska avisera hela tiden får dess ägare högst en avisering i timmen. En övergång till **Budget förbrukad** skickas alltid, även inom den timmen.

> [!TIP]
> Aviseringar till ägare berättar för dem som ansvarar för ett SLO att dess budget är i knipa. För att larma ditt jourteam via eskaleringspolicyer använder du [Larm och incidenter för förbrukningstakt](/docs/slo/burn-rate-alerts). En regel för förbrukningstakt kan också lägga till SLO:ets ägare på varje larm och incident som den skapar.

## Nästa steg

:::cards
- [Larm och incidenter för förbrukningstakt](/docs/slo/burn-rate-alerts): Larma ditt team när budgeten förbrukas för snabbt.
- [Felbudgetpolicy](/docs/slo/error-budget-policy): Skriv ned vad teamet gör medan budgeten tar slut.
- [SLO-metriker och -instrumentpaneler](/docs/slo/metrics): Visa budgeten över tid i ett diagram.
- [SLO:er – Översikt](/docs/slo/introduction): Mål, fönster och driftstoppsstatusar.
:::
