# Opret vedligeholdelseshændelser

Planlæg vedligeholdelse i to korte trin: sig, hvad der sker og hvornår, og derefter hvad det påvirker, og hvem der skal høre om det. Kun titlen skal skrives; alt andet starter med en fornuftig standardværdi. Denne side gennemgår formularen, hvad der sker i det øjeblik, du opretter en begivenhed, hvordan du ændrer den senere, og hvordan du opretter begivenheder fra kode.

:::cards
- [Opret en begivenhed](#opret-en-begivenhed): To trin og en gennemgang.
- [Hvad der sker, når du opretter den](#hvad-der-sker-når-du-opretter-den): Dens nummer, regler, ejere og de første beskeder.
- [Offentliggør den senere](#offentliggør-den-senere): Hold den væk fra dine statussider indtil en dato og et klokkeslæt.
- [Ændr en begivenhed senere](#ændr-en-begivenhed-senere): Dens vindue, ressourcer, statussider og noter.
- [Opret begivenheder fra kode](#opret-begivenheder-fra-kode): API'et, Terraform, arbejdsgange og chat.
:::

## Sådan fungerer det

Formularen stiller to spørgsmål, ét pr. trin, og viser derefter alt i en gennemgang, før den opretter begivenheden. Begivenheden starter i din planlagte tilstand, og dens side åbner.

```mermaid title="To trin og en gennemgang"
flowchart TB
    event["Begivenhed<br/>hvad og hvornår"] --> resources["Berørte ressourcer<br/>hvad det rører"]
    resources --> review["Gennemgang<br/>tjek hvert svar"]
    review --> created["Begivenhedens side<br/>i Planlagt"]
```

## Før du begynder

- **Din rolle.** At oprette en begivenhed kræver **Projektejer**, **Projektadministrator**, **Projektmedlem**, **Vedligeholdelsesadministrator** eller **Vedligeholdelsesmedlem** eller en brugerdefineret rolle med **Create Scheduled Maintenance**.
- **Dine statussider.** For at informere kunderne skal du have en statusside, der viser vedligeholdelseshændelser. Se [Statussider – Oversigt](/docs/status-pages/index).

## Opret en begivenhed

:::steps
### Åbn formularen

Gå til **Planlagt vedligeholdelse → Alle vedligeholdelseshændelser**, og klik på **Opret vedligeholdelseshændelse**. Formularen åbner på sit første trin, **Detaljer om vedligeholdelse**.

### Sig, hvad der sker og hvornår

Skriv en **Titel**, og tilføj en **Beskrivelse**, hvis det hjælper: den er i Markdown og vises på dine statussider. **Begynder den** står allerede på den næste hele time på dit ur, og **Slutter den** en time senere; ændr dem kun, hvis de er forkerte. Når du flytter **Begynder den**, flytter **Slutter den** med, så vinduet bevarer sin længde. **Ejere**, **Etiketter** og **Data Observability Databaser** venter foldet sammen under **Flere felter**.

### Vælg, hvad det påvirker

Klik på **Næste** for at komme til **Berørte ressourcer**. Vælg de **Monitorer**, arbejdet rører. Så snart du vælger én, vises **Skift monitorstatus til** under dem: den status, monitorerne skifter til, når begivenheden starter. Vælg derefter eventuelle **Andre berørte ressourcer**, såsom værter, klynger, databaser, netværkslokationer eller tjenester.

### Vælg, hvem der hører om det

Vælg statussiderne under **Vis begivenhed på disse statussider**. **Notifikationer til abonnenter**, foldet sammen, siger på én linje, hvornår begivenheden vises på dem, og hvem der får besked og hvornår; åbn den for at vælge **På en dato og et klokkeslæt** under **Offentliggør på statussider** eller for at ændre **Når begivenheden planlægges**, **Når begivenheden starter**, **Når begivenheden slutter** eller **Påmindelser før begivenheden**. Linjen følger de valgte statussider: Er ingen valgt, viser ingen af dem vedligeholdelseshændelser, eller sender de, der viser dem, intet til deres abonnenter, siger den det i stedet for at sige, hvem der får besked.

### Opret den

Klik på **Næste** for at se gennemgangen, tjek den, og klik derefter på **Opret vedligeholdelseshændelse**. Begivenhedens egen side åbner.
:::

Intet sendes, før du vælger en statusside: en begivenhed, der ikke vises på nogen statusside, giver ingen abonnent besked. I modsætning til en hændelse når en begivenhed aldrig af sig selv de statussider, der viser dens monitorer: uden valg står der "Vises ikke på nogen statusside" i feltet, og gennemgangen advarer "Denne begivenhed vises ikke på nogen statusside." med de foreslåede sider ét klik væk.

## Formularens felter

| Felt                                 | Trin               | Starter som                     | Hvad det gør                                                                     |
| ------------------------------------ | ------------------ | ------------------------------- | -------------------------------------------------------------------------------- |
| **Titel**                            | **Detaljer om vedligeholdelse**     | Tom, og påkrævet                | Navngiver begivenheden overalt, også på dine statussider.                        |
| **Beskrivelse**                      | **Detaljer om vedligeholdelse**     | Tom                             | Forklarer arbejdet for dine kunder, i Markdown.                                  |
| **Begynder den**                     | **Detaljer om vedligeholdelse**     | Den næste hele time             | Hvornår begivenheden starter af sig selv.                                        |
| **Slutter den**                      | **Detaljer om vedligeholdelse**     | En time efter **Begynder den**  | Hvornår begivenheden slutter af sig selv. Den skal ligge efter **Begynder den**. |
| **Ejere**                            | **Detaljer om vedligeholdelse**     | Ingen                           | Personer og teams, der ejer begivenheden og får besked om den.                   |
| **Etiketter**                        | **Detaljer om vedligeholdelse**     | Ingen                           | Etiketter, som regler og filtre kan matche på.                                   |
| **Monitorer**                        | **Berørte ressourcer** | Ingen                       | De monitorer, der ikke kontrolleres, mens begivenheden står på.                  |
| **Skift monitorstatus til**     | **Berørte ressourcer** | Ingen ændring               | Den status, de monitorer viser under begivenheden, og som deres oppetid tæller. Uden en beholder de deres status, og deres oppetid udelader tiden. Spørges om, så snart en monitor er valgt. |
| **Andre berørte ressourcer**         | **Berørte ressourcer** | Ingen                       | Værter, klynger, databaser, netværkslokationer, tjenester og mere.               |
| **Vis begivenhed på disse statussider** | **Berørte ressourcer** | Ingen                    | De eneste statussider, der kan vise begivenheden eller give deres abonnenter besked. |
| **Notifikationer til abonnenter**    | **Berørte ressourcer** | Offentliggjort med det samme, alle tre tidspunkter slået til, ingen påmindelser | Hvornår begivenheden vises på de sider, og hvornår deres abonnenter får besked. |

To ting udfylder formularen for dig undervejs:

- **Tilknyttede ressourcer.** Når du vælger en monitor, tilføjes de værter, klynger, tjenester og andre ressourcer, den er knyttet til, under **Andre berørte ressourcer**, og en linje under feltet nævner dem. Fjern dem, du ikke vil have. Cloudressourcer tilføjes også: Mens begivenheden er i gang, åbner deres monitorer ingen hændelse eller advarsel.
- **Foreslåede statussider.** Under **Vis begivenhed på disse statussider** foreslås de sider, der viser dine monitorer: klik på en sides navn for at tilføje den, eller på **Tilføj alle**. Intet vælges for dig. Se [Vedligeholdelseshændelser](/docs/status-pages/subscribers#vedligeholdelseshændelser).

## Start fra en ressource eller en skabelon

På fanen **Planlagt vedligeholdelse** for en vært, en Kubernetes-, Proxmox-, Ceph- eller Docker Swarm-klynge, en Docker- eller Podman-vært, en vCenter, en XCP-ng-pool, en OpenStack-cloud, et storage array, en IoT-flåde, en database, en cloudressource, en tjeneste eller en netværkslokation åbner **Opret vedligeholdelseshændelse** den samme formular med den ressource allerede valgt under **Andre berørte ressourcer**, og fanen viser de begivenheder, der påvirker den. Fanen for et lagerelement vælger den forbundne ressource, elementet peger på — en tjeneste, vært, Kubernetes-, Proxmox-, Ceph- eller Docker Swarm-klynge, Docker- eller Podman-vært, vCenter, XCP-ng-pool, OpenStack-cloud, et storage array, en database eller en cloudressource.

**Opret fra skabelon**, ved siden af knappen til at oprette, beder dig om at **Vælg skabelon for planlagt vedligeholdelse** og åbner derefter formularen udfyldt fra skabelonen. Se [Skabeloner og tilbagevendende begivenheder](/docs/scheduled-maintenance/templates).

## Hvad der sker, når du opretter den

I det øjeblik du klikker på **Opret vedligeholdelseshændelse**, gennemgår OneUptime disse trin i denne rækkefølge:

1. **Den får et nummer og en tilstand.** Nummeret kommer fra en tæller pr. projekt og vises med dit præfiks (`SM-42`). Begivenheden starter i din planlagte tilstand, uanset hvilken tilstand en anmodning nævner.
2. **Dens tilstandstidslinje begynder.** Den første række i dens **Tilstandstidslinje** er din planlagte tilstand.
3. **Ejere og etiketter tilføjes**: dem, du har valgt, og derefter dem fra matchende ejer- og etiketregler.
4. **Dine chatværktøjer hører om den.** Slack- og Microsoft Teams-reglerne under **Arbejdsområde** poster den i deres kanaler, og en regel kan oprette en kanal til begivenheden. Dens feed registrerer, at den blev oprettet. Reglerne ser de ejere og etiketter, begivenheden blev oprettet med, så en regel, der spørger, hvem der ejer en begivenhed, eller hvilke etiketter den har, også poster den. Det, der i mellemtiden er sagt om begivenheden, f.eks. de netop tilføjede ejere, følger efter den i de kanaler.
5. **Runbook-regler starter** de runbooks, der matcher begivenheden.
6. **Påmindelser planlægges**, når en påmindelsesregel matcher, for dens ejere.

Inden for et minut efter dens offentliggørelse, som sker med det samme, medmindre du har valgt et **Offentliggør den**, får abonnenterne på dens statussider besked om, at den er planlagt, medmindre du har slået **Når begivenheden planlægges** fra. Arbejdsgangstriggeren **Ved oprettelse: Vedligeholdelseshændelse** starter enhver arbejdsgang, der er bygget på den, og dens ejere hører om den, hvis de har slået den notifikation til: se [Notifikationsindstillinger](/docs/notifications/notification-settings).

## Offentliggør den senere

Planlæg arbejdet så tidligt, du vil, og hold det inden for dit team, indtil dine kunder skal høre om det. Vælg **På en dato og et klokkeslæt** under **Offentliggør på statussider**, i formularen eller i trinnet **Statussider** under begivenhedens **Rediger**, og et **Offentliggør den** før **Begynder den**. Indtil da er begivenheden ikke på nogen af sine statussider: ikke i deres lister, deres oppetidshistorik, deres RSS- og Atom-feeds, deres vedligeholdelseskalender eller deres API og ikke på sit eget link. På det tidspunkt vises den som kommende, og dens abonnenter får én gang besked om, at den er planlagt.

| Hvornår                  | Hvad der sker                                                           | På dine statussider |
| ------------------------ | ----------------------------------------------------------------------- | ------------------- |
| Når du opretter den      | Du vælger et **Offentliggør den** før dens **Begynder den**              | Vises ikke          |
| Dens **Offentliggør den** | Den offentliggøres, og dens abonnenter får besked om, at den er planlagt | Kommende          |
| Dens **Begynder den**    | Den begynder, som enhver begivenhed                                     | I gang              |
| Dens **Slutter den**     | Den slutter                                                             | Overstået           |

- **Indtil da hører abonnenterne intet.** Påmindelser før begivenheden, statusændringer og offentlige noter sendes ikke til dem, mens begivenheden venter.
- **Dens side siger det.** Dens overskrift viser **Endnu ikke på statussider** med det tidspunkt, den vises fra, og **Offentliggør nu** offentliggør den med det samme, efter at have spurgt. Når ingen af dens statussider viser vedligeholdelseshændelser, siger overskriften det i stedet for tidspunktet. Dens **Indstillinger** siger det samme, og listen over begivenheder viser tidspunktet under dens statussider.
- **Ændr den, eller offentliggør med det samme.** Flyt **Offentliggør den** i trinnet **Statussider** under **Rediger**, eller vælg **Med det samme**. Slå **Synlig på statussiden** fra i dens **Indstillinger** for at holde den væk fra dens statussider uanset tidspunktet.
- **Hvad dens statussider gør.** I samme trin siger en note under statussiderne, når de valgte sider ikke vil vise begivenheden for nogen eller ikke vil give nogen besked, og hvorfor, og en note under **Påmindelser før begivenheden** siger, hvilke påmindelser der ikke sendes. Kortet **Detaljer om vedligeholdelse** siger det under **Vist på statussider**, når ingen af dem viser vedligeholdelseshændelser.

## Ændr en begivenhed senere

Alt fra formularen kan ændres på begivenhedens egne sider, undtagen de tre abonnenttidspunkter, som fastlægges én gang, når begivenheden oprettes.

| For at ændre                                | Gå til                                                                         |
| ------------------------------------------- | ------------------------------------------------------------------------------ |
| Titlen, vinduet eller etiketterne           | **Rediger** på kortet **Detaljer om vedligeholdelse** i dens **Oversigt**, trinnet **Detaljer om vedligeholdelse** |
| Statussiderne, hvornår den offentliggøres, eller påmindelserne | Samme **Rediger**, trinnet **Statussider**                   |
| Monitorerne, deres status eller andre ressourcer | **Rediger** på kortet **Berørte ressourcer**                              |
| Beskrivelsen                                | **Beskrivelse** i dens sidemenu                                                |
| Ejerne                                      | **Ejere** i dens sidemenu                                                      |

**Skift monitorstatus til** kan ændres, indtil begivenheden starter. Derefter viser kortet den skrivebeskyttet, fordi monitorerne allerede er i den status. En redigering tilføjer en post i **Feed for planlagt vedligeholdelse**, der nævner, hvad den ændrede; at gemme uden ændringer tilføjer ingen.

## Post noter, mens arbejdet skrider frem

- **Offentlige noter** er opdateringer til dine kunder: de vises på begivenhedens statussider, og hver af dem kan give deres abonnenter besked med **Giv abonnenter på statussiden besked**.
- **Private noter** kan kun læses af dem, der kan se begivenheden.

Skriv en på begivenhedens side **Offentlige noter** eller **Private noter**, eller fra menuen **Handlinger** i **Feed for planlagt vedligeholdelse** med **Tilføj offentlig note** eller **Tilføj privat note**. Den samme menu kører en runbook med **Kør runbook**. En noteskabelon udfylder tekst, dit team ofte skriver: se [Vedligeholdelsesregler og indstillinger](/docs/scheduled-maintenance/settings#noteskabeloner).

## Opret begivenheder fra kode

Begivenhedsmodellen har et standard-API, så `POST /api/scheduled-maintenance` opretter en begivenhed. Godkend dig med en API-nøgle fra **Projektindstillinger → Avanceret → API-nøgler**, sendt i headeren `apikey`; nøglen angiver projektet.

```bash
curl -X POST https://oneuptime.com/api/scheduled-maintenance \
  -H "apikey: $ONEUPTIME_API_KEY" \
  -H "Content-Type: application/json" \
  -d '{
    "data": {
      "title": "Database upgrade",
      "description": "Writes pause for a few minutes while the primary restarts.",
      "startsAt": "2030-06-01T02:00:00Z",
      "endsAt": "2030-06-01T04:00:00Z"
    }
  }'
```

| Felt                                                  | Bemærkninger                                                                              |
| ----------------------------------------------------- | ----------------------------------------------------------------------------------------- |
| `title`, `startsAt`, `endsAt`                          | Påkrævet, som i formularen.                                                               |
| `monitors`, `statusPages`, `labels`                   | Begivenhedens monitorer, statussider og etiketter, alle fra API-nøglens projekt.         |
| `changeMonitorStatusToId`                             | Den monitorstatus, dens monitorer skifter til, når den starter.                      |
| `currentScheduledMaintenanceStateId`                  | Ignoreres: hver begivenhed starter i din planlagte tilstand.                              |
| `shouldStatusPageSubscribersBeNotifiedOnEventCreated` | Kontakten **Når begivenheden planlægges**. De to andre tidspunkter har deres egne felter. |
| `publishOnStatusPageAt`                               | Hvornår begivenheden offentliggøres på sine statussider, og dens abonnenter får besked om, at den er planlagt. Udeladt: med det samme. |

Den samme begivenhed som kode er Terraform-ressourcen `oneuptime_scheduled_maintenance_event`: se [Eksempler](/docs/terraform/examples#planlagt-vedligeholdelse). En arbejdsgang opretter én med sit trin **Opret Vedligeholdelseshændelse (én post)**, og `/oneuptime maintenance` åbner formularen i Slack: se [Slack](/docs/workspace-connections/slack#opret-hændelser-og-vedligeholdelse-fra-slack).

## Fejlfinding

:::details Slutter den skal ligge efter Begynder den
Vinduet skal være i orden: begivenheden slutter, efter at den er startet. Flyt først **Begynder den**, da **Slutter den** følger med, og indstil derefter **Slutter den**.
:::

:::details Skift monitorstatus til mangler i formularen
Der spørges kun om den, når begivenheden har en monitor. Vælg én under **Monitorer**, så vises den lige under dem.
:::

:::details Skift monitorstatus til kan ikke længere ændres
Begivenheden er startet, og dens monitorer er allerede i den status. Statussen gælder fra det øjeblik, begivenheden starter, til den slutter.
:::

:::details Offentliggør den siger, at den skal ligge før Begynder den
En begivenhed offentliggøres, så dine kunder hører om arbejdet, før det begynder. Vælg et **Offentliggør den** før **Begynder den**, eller **Med det samme**.
:::

## Næste skridt

:::cards
- [Vedligeholdelsestilstande](/docs/scheduled-maintenance/states): Hvad der starter og afslutter en begivenhed, og hvordan du flytter den manuelt.
- [Skabeloner og tilbagevendende begivenheder](/docs/scheduled-maintenance/templates): Gem formularens svar til næste gang.
- [Abonnenter og meddelelser](/docs/status-pages/subscribers#vedligeholdelseshændelser): Præcis hvem der får besked, og hvornår.
- [Vedligeholdelsesregler og indstillinger](/docs/scheduled-maintenance/settings): Tilføj ejere, etiketter og påmindelser automatisk.
:::
