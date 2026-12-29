# Etikett- och ägarregler

Etikettregler och ägarregler håller ordning på dina resurser åt dig. En **etikettregel** sätter etiketter på varje ny resurs som den matchar, och en **ägarregel** lägger till användare och team som ägare: så får en ny databasincident etiketten _Databas_ och ägs av databasteamet, utan att någon behöver komma ihåg det.

:::cards
- [Skapa en regel](#skapa-en-regel): Två steg: vad regeln matchar, och sedan vad den lägger till.
- [Ärv etiketter och ägare](#ärv-etiketter-och-ägare): För vidare det som en händelses monitorer, värdar och tjänster bär.
- [När regler körs](#när-regler-körs): Nya resurser, och **Kör nu** för dem du redan har.
:::

## Så fungerar det

Regler körs när en resurs skapas. Varje aktiverad regel kontrollerar sina villkor mot den nya resursen, och varje regel som matchar lägger till det den lägger till.

```mermaid title="Vad som händer när en resurs skapas"
flowchart TB
    C["En resurs skapas"] --> R["Varje aktiverad regel<br/>för den sortens resurs"]
    R --> M{"Matchar villkoren?"}
    M -->|"Nej"| X["Inget läggs till"]
    M -->|"Ja"| A["Etiketter eller ägare läggs till"]
    A --> N["Ägare aviseras om<br/>Avisera ägare är på"]
```

Etiketter och ägare är det du filtrerar och grupperar resurser efter, de avgör vem OneUptime aviserar om dem och vad [behörigheter begränsade till etiketter eller egna resurser](/docs/permissions/index) når. Regler håller dem enhetliga utan att någon behöver komma ihåg det.

## Var du hittar reglerna

Varje produkt med etiketter och ägare har båda sorterna under sina **Inställningar** (för monitorer, statussidor, incidenter, larm, schemalagt underhåll och Datasäkerhet under **Regler**): monitorer, incidenter och incidentepisoder, larm och larmepisoder, underhållshändelser, statussidor, tjänster, värdar, Kubernetes-kluster, Docker-värdar, Docker Swarm-kluster, Podman-värdar, Proxmox-kluster, OpenStack-moln, VMware vCenter, Ceph-kluster, lagringsmatriser, databaser, datalager, tabeller, köer, IoT-flottor, serverlösa funktioner, molnresurser, RUM-applikationer, instrumentpaneler, jourpolicyer, jourscheman, policyer för inkommande samtal, arbetsflöden, runbooks, nätverksenheter och SLO:er.

Etikettregler för monitorer finns till exempel under **Monitorer → Regler → Etikettregler**, och etikettregler för SLO:er under **SLOs → Inställningar → Etikettregler**. **Inställningar** och **Regler** är hopfällda i sidomenyn från början: klicka på avsnittets rubrik för att öppna det. Sidorna för incidenter och larm har en flik **Incidentregler** (eller **Larmregler**) och en flik **Episodregler**.

## Skapa en regel

Alla etikett- och ägarregler skapas på samma sätt, i två steg.

:::steps
### Öppna listan med regler

Öppna produktens sida **Etikettregler** eller **Ägarregler** och klicka på knappen för att skapa, som är uppkallad efter regeln, till exempel **Skapa Monitor Label Rule**.

### Välj vad regeln matchar

I steget **Matcha** börjar **Gäller för** på alla nya resurser, till exempel **Alla värdar** i en värdregel. För att snäva in regeln väljer du **Endast värdar som uppfyller villkoren** och fyller i villkoret som öppnas; klicka på **Lägg till villkor** för varje annat villkor som resursen måste uppfylla. Med två eller fler väljer du **Matcha alla** eller **Matcha något**. En etikettregel för incidenter eller larm kan också matcha på **Monitortyp**, så att allt som dina certifikatmonitorer rapporterar får samma etikett.

### Välj vad regeln lägger till

I steget **Etiketter** väljer du **Etiketter att lägga till**. I en ägarregel heter steget **Ägare**: **Lägg till ägare** öppnar en enda lista med personer och team.

**Namn** fylls i utifrån det du väljer (_Lägg till Production_, _Lägg till Platform som ägare_) och följer dina val tills du skriver ett eget namn. En regel som bara ärver får i stället namn efter det den ärver från (se nedan).

### Kontrollera de hopfällda fälten

**Fler fält** innehåller den valfria **Beskrivning** och, i en ägarregel, **Avisera ägare**, som är på som standard: de ägare som en regel lägger till får samma avisering ”du har lagts till som ägare” som en ägare som läggs till för hand. Stäng av den för att lägga till ägare utan att avisera dem.

### Spara regeln

I det sista steget klickar du på knappen som är uppkallad efter regeln igen, till exempel **Skapa Monitor Label Rule**. Regeln är aktiverad från början, och listan visar den med en grön märkning **Aktiverad**.
:::

En ny regel måste lägga till något: minst en etikett (eller ägare) eller, i en regel för incidenter, larm eller schemalagt underhåll, något som den ärver (se nedan). För att pausa en regel utan att ta bort den stänger du av **Aktiverad** i dess redigeringsformulär; listan visar då en grå märkning **Inaktiverad**. På en ägarregel för incidenter eller larm räcker det också med ett team under **Skaparens team**.

### Oavsett hur regeln skapas

Detsamma gäller för en regel som skapas via API:t, Terraform, ett arbetsflöde eller en [import av etikettregler](/docs/configuration/label-rule-import-export): OneUptime avvisar en ny regel som inte lägger till något, med ett meddelande som nämner fälten som ska fyllas i. Meddelandena är på engelska på alla språk.

| Regel | Meddelande |
| --- | --- |
| Etikettregel | This label rule adds nothing. Choose at least one label in Labels to Add. |
| Etikettregel för incidenter, larm eller schemalagt underhåll | This label rule adds nothing. Choose at least one label in Labels to Add, or turn on an Inherit Labels switch. |
| Ägarregel | This owner rule adds nothing. Choose at least one user or team in Owner Users or Owner Teams. |
| Ägarregel för incidenter eller larm | This owner rule adds nothing. Choose at least one user or team in Owner Users or Owner Teams, a team in Creator's Teams, or turn on an Inherit Owners switch. |
| Ägarregel för schemalagt underhåll | This owner rule adds nothing. Choose at least one user or team in Owner Users or Owner Teams, or turn on an Inherit Owners switch. |

- **API**: sätt `labelsToAdd` (eller `ownerUsers` / `ownerTeams`) till minst en post i projektet, eller en av regelns brytare `inheritLabelsFrom…` (`inheritOwnersFrom…`) till `true`, en JSON-boolean. På en ägarregel för incidenter eller larm räcker det också med ett team i `creatorTeams`.
- **Terraform**: en resurs för en etikett- eller ägarregel som inte lägger till något misslyckas vid `terraform apply` med meddelandet ovan. Ge den `labels_to_add` (eller `owner_users` / `owner_teams`) eller slå på en av dess arvsbrytare.

Regler som du redan har påverkas inte: se [Redigera en regel](#redigera-en-regel).

## Ärv etiketter och ägare

Regler för incidenter, larm och schemalagt underhåll kan också föra vidare det som resurserna som en händelse berör bär. Under **Etiketter att lägga till** (eller **Ägare**) innehåller det hopfällda avsnittet **Ärv etiketter** (eller **Ärv ägare**) sex brytare:

- **Ärv etiketter från monitorer**: varje etikett på incidentens monitorer sätts också på incidenten. Ett larm har en monitor, så i en larmregel heter brytaren **Ärv etiketter från övervakning** (och i en ägarregel för larm **Ärv ägare från övervakning**).
- **Ärv etiketter från värdar**, **Ärv etiketter från Kubernetes-kluster**, **Ärv etiketter från Docker-värdar**, **Inherit Labels From Podman Hosts** och **Ärv etiketter från tjänster** gör samma sak för de resurserna.

Ägarregler har samma sex brytare för ägare (**Ärv ägare från monitorer** och så vidare). Så länge ingen brytare är på berättar det hopfällda avsnittet vad det är till för; i en regel som ärver öppnas det av sig självt. Episodregler har inga arvsbrytare.

En regel som ärver kan lämna **Etiketter att lägga till** (eller **Ägare**) tomt: den lägger till det den ärver. En sådan regel får namn efter det den ärver från:

| Påslagna brytare | Namn |
| --- | --- |
| **Ärv etiketter från monitorer** | _Ärv etiketter från: monitorer_ |
| **Ärv etiketter från monitorer** och **Ärv etiketter från värdar** | _Ärv etiketter från: monitorer, värdar_ |
| **Ärv etiketter från övervakning**, i en larmregel | _Ärv etiketter från: monitor_ |

Namnet följer brytarna tills du väljer en etikett (då får regeln namn efter sina etiketter) eller skriver ett eget namn.

### Skaparens team

En ägarregel för incidenter eller larm har en post till, sist i avsnittet **Ärv ägare**: **Skaparens team**, en lista med team. När den som deklarerar en matchande incident, eller skapar ett matchande larm, är medlem i ett team på listan blir det teamet också ägare. Det är en lista och inte alla personens team, eftersom folk som standard går med i projektets team **Medlemmar**, och att göra alla till ägare hjälper ingen. En incident eller ett larm som en monitor, ett arbetsflöde, ett formulär eller en API-nyckel skapar har ingen skapare och får inget av de här teamen. De aviseras som regelns **Avisera ägare** säger, och en regel som bara lägger till dem heter _Lägg till skaparens team som ägare_. Via API:et är listan `creatorTeams`.

Den som deklarerar en incident eller skapar ett larm blir en av dess ägare vad reglerna än säger, och skapandeformulären nämner i sin sammanfattning varje ägarregel som kommer att köras, och vem den kommer att lägga till: se [Vem som äger den](/docs/incidents/declaring-incidents#vem-som-äger-den).

## Redigera en regel

En regels redigeringsformulär har samma två steg och lägger till brytaren **Aktiverad**. Det kräver inte det som regeln lägger till: en regel som sparades innan OneUptime frågade (via API:t, Terraform, en import eller det gamla formuläret) kanske inte lägger till något alls, och en redigering kan ta bort allt som en regel lägger till.

En sådan regel kan fortfarande byta namn, stängas av eller tas bort, även via API:t och Terraform. Listan märker en regel som inte lägger till något med **Lägger inte till något** bredvid dess status, och det gör även regelns egen sida. Redigera den för att välja vad den lägger till, eller ta bort den.

En regel vars matchande etiketter alla har tagits bort stängs av i stället för att matcha alla resurser, och listan märker den med **Begränsad till borttagna poster** bredvid dess status. Redigera den för att välja vad den matchar, och slå sedan på den. Se [När posterna som en regel är begränsad till tas bort](/docs/incidents/settings#när-posterna-som-en-regel-är-begränsad-till-tas-bort).

## När regler körs

Varje aktiverad regel körs när en resurs skapas, från instrumentpanelen eller via API:t, och varje regel som matchar lägger till det den lägger till:

- Om flera regler matchar lägger alla till sina etiketter och ägare.
- En regel tar aldrig bort något: varken etiketter eller ägare som någon lagt till för hand, eller sådana som den själv har lagt till.
- En inaktiverad regel gör ingenting.

En regel som du skriver i dag gäller för de resurser som skapas efteråt. För att tillämpa den på dem du redan har använder du **Kör nu**: se [Köra regler på befintliga resurser](/docs/configuration/run-rules-now). Etikettregler kan också kopieras mellan projekt: se [Importera och exportera etikettregler](/docs/configuration/label-rule-import-export).

## Mönster

Ett mönster i en regels villkor är ett reguljärt uttryck i JavaScripts syntax, som `^checkout-.*`, och skiljer inte på stora och små bokstäver. OneUptime kör det på en tid som bara växer med texten det läser, hur mönstret än är skrivet. Lookaheads och lookbehinds fungerar, som `^prod-(?!test)` och `(?<=db-)\d+`.

Två sorters mönster kan inte köras på det sättet. En regel med ett av dem avvisas när du sparar den, från instrumentpanelen, API:t, Terraform eller en import, med ett meddelande som säger vad du ska ändra:

- En bakåtreferens, som `\1` eller `\k<name>`, som matchar igen det som en tidigare grupp matchade.
- Ett mönster som är för stort för att köras, som ett som upprepar en del tusentals gånger.

En regel som sparats tidigare med ett av dem matchar ingenting förrän du ändrar dess mönster. Det gäller alla sorters regler med mönster, inte bara etikett- och ägarregler.

Ett projekts regler av ett slag delar också en arbetskvot för varje resurs de kontrollerar. Den är långt större än verkliga regler behöver: tiotusen enkla mönster ryms i den, och varje text som reglerna läser, till exempel en lång beskrivning, ökar den i förhållande till sin längd. En regel vars mönster behöver mer än det som finns kvar matchar inte den resursen, inte ens när dess villkor är att en text inte matchar. En sekretessregel som inte kan kontrolleras helt räknas i stället som en träff: incidenten, larmet eller episoden blir privat, och dess flöde nämner de regler som inte kunde kontrolleras.

## Regler som skrivs via API:t eller Terraform

Instrumentpanelen sparar vad en regel gäller för som villkor, i regelns fält `criteria`. API:t, Terraform, CLI:t och arbetsflöden kan också skriva dem, eller skriva en inställning för varje sak som regeln tittar på, som `hostNamePattern` eller `hostLabels` i en värdregel. De här två säger samma sak:

```json
{ "hostNamePattern": "^db-" }
```

```json
{
  "criteria": {
    "schemaVersion": 1,
    "filterCondition": "All",
    "filters": [
      {
        "field": "hostNamePattern",
        "operator": "MatchesPattern",
        "value": "^db-"
      }
    ]
  }
}
```

En regel som har `criteria` följer bara dem, och det som skrevs sist gäller. Så är det för alla sorters regler, inte bara etikett- och ägarregler:

- **En inställning som skrivs till en regel med villkor** ersätter det de sade om den. `criteria` blir `null`, och regelns andra inställningar innehåller det villkoren sade.
- **Inställningar kan inte säga allt**: till exempel varken **Matcha något** eller **Innehåller inte**. En ändring som skulle förlora ett sådant villkor avvisas, med ett meddelande som säger vad du ska skicka i stället.
- **`criteria` och inställningar som skickas tillsammans** måste säga samma sak, annars avvisas förfrågan.
- **För att följa inställningar igen** skickar du dem tillsammans med `criteria` som `null`.

Att spara en regel i instrumentpanelen ändrar bara vad den gäller för om du ändrar dess villkor. Gör någon det, och Terraform hanterar regeln, visar nästa plan skillnaden och nästa `terraform apply` återställer regeln till det som filen säger. Om den avvisas, för att de nya villkoren säger något som inställningar inte kan, lägger du `criteria` i filen eller ersätter regeln med en ny: `terraform apply -replace`.

## Nästa steg

:::cards
- [Köra regler på befintliga resurser](/docs/configuration/run-rules-now): Tillämpa en regel på de resurser du redan har.
- [Importera och exportera etikettregler](/docs/configuration/label-rule-import-export): Kopiera etikettregler mellan projekt som JSON.
- [Incidentinställningar och automatisering](/docs/incidents/settings): De andra regler som en incident kan köra.
- [Etikett- och ägarregler för SLO:er](/docs/slo/label-and-owner-rules): Vad SLO-regler matchar på.
:::
