# Runners

En **runbook-agent**, som heter **Runner** i instrumentpanelen, är en liten självhostad process som kör JavaScript-, Bash-, SSH- och kubectl-stegen i dina runbooks **i din egen infrastruktur**. OneUptime Worker kör aldrig dina skript: den köar dem, och den Runner som stegets författare valde tar varje jobb, kör det och skickar tillbaka resultatet. Den här sidan är till för dem som installerar och driver Runners. Ett steg som inte väljer någon Runner körs på [projektets standard-Runner](#projektets-standard-runner), om du har angett en; annars körs ett JavaScript-steg på en [global Runner](#globala-runners), en av dem som OneUptime kör för alla projekt.

:::cards
- [Installera en Runner](#installera-en-runner): Från instrumentpanelen till en ansluten container i fem steg.
- [Peka ett steg mot en Runner](#peka-ett-steg-mot-en-runner): Bind ett steg till den Runner som ska köra det.
- [Projektets standard-Runner](#projektets-standard-runner): Den Runner som ett steg eller ett kodrepository körs på när det inte väljer någon.
- [Globala Runners](#globala-runners): De Runners som OneUptime kör för alla projekt, och vad de kör.
- [Tidsgränser](#tidsgränser): Claim- och körningstidsgränser och hur de samverkar.
- [Miljövariabler](#miljövariabler): Vad containern läser vid start.
:::

## Så fungerar det

```mermaid title="Vad som går över nätverket mellan en Runner och OneUptime"
flowchart TB
    subgraph cloud["OneUptime"]
        direction LR
        worker["Workern köar steget"]
        ingest["Runner-API"]
    end
    subgraph yours["Din infrastruktur"]
        direction LR
        runner["Runner-container"]
        targets["Värdar, kluster, interna tjänster"]
    end
    worker --> ingest
    runner -->|"Utgående HTTPS, Runner-ID och nyckel"| ingest
    ingest -->|"Taget jobb med dess hemligheter"| runner
    runner -->|"Skript, SSH eller Kubernetes-API"| targets
```

1. Du skapar en Runner i OneUptime. OneUptime genererar ett ID och en hemlig nyckel åt den.
2. Du kör Runner-containern på en värd i din infrastruktur med det ID:t, den nyckeln och din OneUptime-URL.
3. Runnern ber OneUptime om arbete var 5:e sekund och rapporterar var 60:e sekund att den lever.
4. När du skriver ett JavaScript-, Bash-, SSH- eller kubectl-steg väljer du Runnern i en listruta under stegets **Fler fält**. Steget binds till den Runnern. Ett steg som inte väljer någon körs på projektets standard-Runner, om du har angett en, och annars körs ett JavaScript-steg på **Global Runner**.
5. När steget körs köar Workern ett jobb med `targetAgentId` satt till den Runnern. Bara den Runnern kan ta det.
6. Runnern kör jobbet lokalt — `bash -c <script>` för Bash och kubectl, Runnerns egen JavaScript-sandlåda för JavaScript, en SSH-anslutning som kör skriptet med bash på maskinen — fångar resultatet, döljer stegets hemligheter i det och skickar tillbaka det. Worker återupptar runbooken med resultatet.

Runnern behöver bara **utgående HTTPS** till din OneUptime-instans. Den tar inte emot några inkommande anslutningar.

En Runner har bara sitt ID och sin nyckel. Allt annat får den med jobbet den tar: ett skript med de [runbook-variabler](/docs/runbooks/variables) det nämner ifyllda, och ett SSH-stegs nyckel eller lösenord eller ett kubectl-stegs kubeconfig. Den får en hemlighet bara när hemligheten tillåter det. Därför kan alla som har en Runners nyckel agera som den Runnern: behandla nyckeln som de hemligheter den får använda.

## Varför skript körs på en Runner

Att köra skript på OneUptime Worker hade två problem:

- **Förtroendegräns.** Alla som kunde skriva ett runbook kunde köra kod på Workern med åtkomst till allt som Workern kunde nå.
- **Räckvidd.** De flesta användbara steg verkar på _din_ infrastruktur ("starta om den här tjänsten", "slå upp en post i vår interna databas"), inte på OneUptimes.

Med Runners körs de stegen på en värd som du styr, och du bestämmer vad den värden får göra. HTTP-begäran- och AI-steg körs fortfarande på Workern, eftersom de inte behöver något från ditt nätverk.

## Globala Runners

Globala Runners är de Runners som OneUptime kör för alla projekt. Ett JavaScript-steg som inte väljer en egen Runner körs på en av dem, om inte projektet har en [standard-Runner](#projektets-standard-runner), så du kan skriva det innan du installerar något alls. **Runbooks → Runbook-agenter** listar dem under **Globala Runners**, ovanför dina egna Runners, och rullgardinsmenyn **Runner** i ett JavaScript-steg erbjuder **Global Runner** först, eller direkt efter projektets standard-Runner. Rullgardinsmenyn i ett Bash-, SSH- eller kubectl-steg visar den sist, nedtonad, med **Kör bara JavaScript-steg.** De stegen körs på en egen Runner, inne i ditt nätverk, aldrig på en som alla projekt delar.

| | Global Runner | Din egen Runner |
| --- | --- | --- |
| Steg den kör | JavaScript | JavaScript, Bash, SSH och kubectl |
| Vad ett steg kan nå | Offentliga internetadresser | Det som dess värd kan nå |
| Längsta körning för ett steg | 5 minuter | 1 timme |
| Hemliga variabler | De som du låter globala Runners använda | De som listar den |
| OneUptime AI:s Bash-kommandon | Aldrig | För de AI-regler som väljer den |
| OneUptime AI:s kodkorrigeringar | Öppnas för granskning utan att byggas eller testas | Byggs och testas innan pull requesten öppnas |

En global Runner kör stegen från många projekt, så varje steg hålls åtskilt från alla andra:

- Varje steg körs i en egen JavaScript-sandlåda, skapad för det steget och slängd efteråt: inga filer, inga processer, inga miljövariabler och ingenting som sparas från ett steg till nästa. Själva sandlådan körs i en process som startas bara för det steget, som en egen användare: processen har inget av Runnerns nyckel, inställningar eller filer och avslutas med steget. Stegets process har dessutom inget eget nätverk — den kan inte öppna någon socket — så kod som tog sig ut ur sandlådan når ingenting av sig själv, varken ditt kluster, ditt Docker Compose-nätverk, Kubernetes-API:et eller en moln-metadata-endpoint; Runnern gör stegets HTTP-förfrågningar åt den, genom samma kontroll. Detta gäller på Docker Compose och i Kubernetes, inklusive OpenShifts begränsade säkerhetskontext, utan någon extra capability.
- Dess HTTP-förfrågningar når bara offentliga internetadresser, aldrig en privat adress, en loopback- eller link-local-adress eller en slutpunkt för molnmetadata, så en global Runner når aldrig ditt nätverk.
- Den får en hemlig variabel bara när variabelns brytare **Globala Runners får använda den** är påslagen, och bara för ett steg i variabelns eget projekt.
- Ett projekt kör högst tre steg åt gången på globala Runners, så inget projekt håller dem för sig själv.

En global Runner tar också OneUptime AI:s kodkorrigeringar, i varje kodrepository som arbetar på **Global Runner**. Den skriver varje korrigering och pushar dess gren, och OneUptime öppnar pull requesten, men den kör inget kommando, inte ens repositoryts setup-, bygg- och testkommandon, så pull requesten säger att kontrollen hoppades över. Den når bara Git-servrar på internet, över HTTPS, utom på en egenhostad OneUptime, där den också får nå de privata Git-servrar som servern själv får nå. Den agerar bara för de korrigeringar den tar, och får ett repositorys token bara medan den arbetar med en korrigering där. Ett GitHub-repositorys token når bara det enda repositoryt och pushar till det, men öppnar ingen pull request; ett GitLab-repositorys är, där GitLab låter OneUptime skapa den, en projektåtkomsttoken skapad för just den korrigeringen, som bara når det enda projektet, pushar och anropar inget API, och upphör av sig själv senast vid slutet av nästa dag i UTC. Båda återkallas när korrigeringen är klar.

En global Runner som är äldre än 14.0.94, eller som startats med `ONEUPTIME_RUNNER_ENABLE_CODE_FIXES=false`, tar inga kodkorrigeringar, och OneUptime räknar inte med den för dem. Ett repository på **Global Runner** säger då att ingen global Runner som är online tar AI-kodkorrigeringar, och sidan **Globala Runners** i administratörspanelen säger varför under den Runnerns status.

En huvudadministratör kan hålla en global Runner helt borta från kodkorrigeringar: dess reglage **Kör AI-kodkorrigeringar**, under **Fler fält** på sidan **Globala Runners** i administratörsdashboarden, är på som standard. Avstängd ger OneUptime den Runnern ingen kodkorrigering och lämnar den inget repositorys token, så den kör bara JavaScript-steg. På OneUptime Cloud arbetar globala Runners bara i GitHub- och GitLab-repositories, med den token som skapas för varje korrigering: ett Forgejo-, Gitea- eller Git-repository nås med anslutningens egen token, så dess kodkorrigeringar körs på en av dina egna Runners, och så gör ett GitLab-repositorys när GitLab inte låter OneUptime skapa den token. GitLab skapar en bara för token från någon med rollen Maintainer och omfånget `api`, på självförvaltad GitLab eller GitLab.com Premium eller Ultimate. En självhostad installation som betjänar flera hyresgäster vars kod måste hållas åtskild kan slå på samma regel med `GLOBAL_RUNNERS_CODE_FIX_GITHUB_ONLY=true`; en installation med en enda hyresgäst är oförändrad.

Välj en av dina egna Runners för ett steg som måste nå ditt nätverk, eller för att hålla steget på värdar som du styr. För att hålla varje steg på dina egna Runners stänger du av **Använd globala Runners** längst ned på **Runbooks → Runbook-agenter**. Ett JavaScript-steg som inte väljer någon Runner körs då på projektets standard-Runner eller misslyckas, om ingen är angiven, och säger det, tills det väljer en av dina; ett steg som väljer en av dina Runners behåller den i vilket fall som helst. Ett kodrepository som inte väljer någon Runner i sina inställningar i Kod arbetar också på projektets standard-Runner eller, om ingen är angiven, på en global Runner, och behöver en av dina medan reglaget är avstängt; se [Kod](/docs/ai/ai-agent#välj-repositoryts-runner).

### Var globala Runners kommer ifrån

I OneUptime Cloud kör OneUptime dem. En egenhostad installation kör som standard en egen, precis som den kör sina egna globala sonder: tjänsten `global-runner` i Docker Compose och distributionen `globalRunner` i Helm-diagrammet. Den har sin egen nyckel, `GLOBAL_RUNNER_KEY`, och inget annat från servern.

En huvudadministratör kan lägga till fler för att köra steg och kodkorrigeringar från andra värdar: öppna **Inställningar** och sedan **Globala Runners** i administratörspanelen, skapa en och kör det kommando som dess **Visa ID och nyckel** ger på en värd som når internet. Behåll standardinställningarna för den containern: en container som startas med `no-new-privileges`, eller utan förmågorna `SETUID` och `SETGID`, kan inte köra varje steg som en egen användare, så dess steg körs som Runnerns egen användare, fortfarande vart och ett i en egen process, och dess logg säger det.

För att stänga av den medföljande anger du `GLOBAL_RUNNER_REPLICAS=0` i Docker Composes `config.env`, eller `globalRunner.enabled` till `false` i Helm-diagrammet. Helt utan global Runner listar **Runbooks → Runbook-agenter** bara dina egna Runners, och varje JavaScript-steg och varje kodrepository väljer en av dem.

### När en global Runner slutar skicka heartbeats

En global Runner har inga ägare att meddela, så OneUptime meddelar huvudadministratörerna när en slutar skicka heartbeats:

- **OneUptime-hälsa**, i administratörspanelen, nämner varje global Runner som inte har skickat någon heartbeat på 5 minuter, och sedan när. Medan ingen annan global Runner skickar heartbeats är det något att åtgärda, eftersom runbook-steg som använder globala Runners väntar och sedan misslyckas. Det försvinner så snart Runnern skickar en heartbeat igen.
- **Aviseringar om avbrott** säger när en global Runner går offline, och en gång till när ingen är det längre, precis som när e-post eller de globala sonderna slutar fungera. Se [Få veta när e-post eller sonderna slutar fungera](/docs/emails/email-providers#få-veta-när-e-post-eller-sonderna-slutar-fungera).
- Checklistan på `/admin/setup` säger om en global Runner skickar heartbeats, så länge det finns en.

En global Runner som aldrig har skickat någon heartbeat sägs inte vara offline, eftersom ingen har startat den än, och de minuter då OneUptime självt var nere räknas inte. Medan Runbooks och Code båda är avstängda på servern sägs ingenting om globala Runners.

För att få tillbaka en startar du dess container igen på dess värd och läser dess logg för att se orsaken. För installationens egen kontrollerar du tjänsten `global-runner` i Docker Compose, eller deploymenten `globalRunner` i Helm-diagrammet. Ta bort en global Runner som du har lagt till och som är borta för gott på sidan **Globala Runners**.

Sidan **Globala Runners** visar också varje Runners version under dess status, och när den är äldre än serverns: hämta dess avbildning igen och starta om den.

## Innan du börjar

- **En värd med Docker** i din infrastruktur som kan nå din OneUptime-URL över HTTPS och de system som dina steg verkar på.
- **En roll som skapar Runners.** Projektägare, Projektadministratör, Projektmedlem och Runbook-administratör kan skapa en. Bara en Projektägare, Projektadministratör eller Runbook-administratör kan se en Runners nyckel, som installationskommandot innehåller. Bara de kan också välja en Runners nyckel: en Runner som någon annan skapar får en nyckel som OneUptime genererar, och att skapa den visar inte nyckeln för dem.

## Installera en Runner

### 1. Skapa agentposten

Gå till **Runbooks → Runbook-agenter** och skapa en ny agent. Klicka på **Skapa Runner** och fyll i dess fält, alla på en sida:

| Fält | Var | Anteckningar |
| --- | --- | --- |
| **Namn** | På sidan | Ett läsbart namn, vanligtvis var den körs och vad den kan nå, till exempel `prod-eu-west-1`. Det är det här du väljer när du skriver ett steg. |
| **Beskrivning** | På sidan | Valfritt. En mening om vad den här värden kan nå. |
| **Kör Runbooks** | Under **Fler fält** | Påslaget som standard. Låter den här Runnern ta runbook-steg. |
| **Etiketter** | Under **Fler fält** | Valfritt. |

En Runner hämtar en ändring av sina funktioner vid nästa heartbeat; den behöver inte startas om. AI är ingen funktion. Ett kodrepository väljer i sina inställningar i Kod den Runner som AI arbetar i det på, och Runnerns sida listar de repositoryn som väljer den. En AI-regel väljer den Runner som OneUptime AI kör sina kommandon på: Det är valet av en Runner där som låter OneUptime AI:s kommandon köras på den. Runnerns sida listar också de AI-regler som väljer den.

### 2. Kopiera installationskommandot

Klicka på **Visa installationsinstruktioner** på Runnerns rad. Dialogen **Konfiguration av Runbook-agent** visar ett `docker run`-kommando som redan innehåller den här Runnerns ID och nyckel. Samma kommando finns på Runnerns egen sida under **Installationsinstruktioner**.

Bara en Projektägare, Projektadministratör eller Runbook-administratör kan läsa nyckeln. Alla andra ser "Du har inte behörighet att visa nyckeln för den här runbook-agenten" i stället för kommandot.

### 3. Kör det på en värd i din infrastruktur

Kör kommandot på en värd i din miljö som kan:

- nå din OneUptime-instans över HTTPS, och
- göra det som dina steg behöver, till exempel nå andra värdar via SSH, anropa ett klusters API-server eller prata med en databas.

```bash
docker run --name oneuptime-runner --restart unless-stopped \
  -e ONEUPTIME_RUNNER_ID=<runner-id> \
  -e ONEUPTIME_RUNNER_KEY=<runner-key> \
  -e ONEUPTIME_URL=https://oneuptime.yourdomain.com \
  -d oneuptime/runner:{{RUNNER_IMAGE_TAG}}
```

Varje OneUptime tillhandahåller installationsskriptet från sin egen version: Kommandot nedan laddar ned det från `https://oneuptime.com`, så på en egenvärdad OneUptime ersätter du den adressen med din URL. Installationsskriptet sparas först som `install.sh`, så att du kan läsa det innan du kör det.

```bash
curl -fsSL https://oneuptime.com/install/runner -o install.sh
ONEUPTIME_URL=https://oneuptime.yourdomain.com \
  ONEUPTIME_RUNNER_ID=<runner-id> \
  ONEUPTIME_RUNNER_KEY=<runner-key> \
  bash install.sh
```

### 4. Kontrollera att agenten är ansluten

Gå tillbaka till **Runbooks → Runbook-agenter**. Inom en minut efter att containern har startat bör Runnerns **Status** visa **Ansluten** med en färsk **Senast sedd**. På Runnerns egen sida visar kortet **Status för Runbook-agent** dess **Version av Runbook-agent** och **Värd**. Om den fortsätter att visa **Aldrig ansluten** eller **Frånkopplad**, se [Felsökning](#felsökning).

### 5. Håll agenten uppdaterad

När en agent kör en äldre version än din OneUptime visas en varningssymbol bredvid dess **Version av Runbook-agent** på dess sida. Välj den för att se hur du uppgraderar: hämta den nya imagen, ta bort containern och kör sedan installationskommandot från steg 2 igen. En agent som Kubernetes-agentens chart installerade uppgraderas i stället med chartet.

```bash
docker pull oneuptime/runner:{{RUNNER_IMAGE_TAG}}
docker rm -f oneuptime-runner
```

## Peka ett steg mot en Runner

:::steps
### Lägg till ett steg som körs på en Runner

Lägg till ett JavaScript-, Bash-, SSH- eller kubectl-steg i ditt runbooks **Steg**.

### Välj Runnern

Öppna stegets **Fler fält**: Dess listruta **Runner** visar alla Runners i projektet och om de är anslutna, och den hopfällda raden nämner den Runner som steget körs på. Om projektet inte har någon än säger steget det och hänvisar dig till **Runbooks › Runners**. Det första valet är det som ett steg som inte väljer någon Runner körs på: [projektets standard-Runner](#projektets-standard-runner), markerad med **Projektstandard**, eller annars, för ett JavaScript-steg, **Global Runner**.

### Spara stegen

Klicka på **Spara steg**. När en körning når steget köar Workern ett jobb till den Runnerns ID, och bara den Runnern kan ta det. Ett steg på **Global Runner** väntar på den globala Runner som är ledig.
:::

Bash körs med `bash -c`. JavaScript körs i Runnerns egen JavaScript-sandlåda utan åtkomst till filsystemet eller processer; det kan anropa publika HTTP-API:er med `axios`, men inte adresser på ett privat nätverk. Ett SSH- eller kubectl-steg loggar in med en hemlig [runbook-variabel](/docs/runbooks/variables), som måste lista stegets Runner under **Dina Runners som får använda den**.

Behöver du mer än en Runner? Skapa dem och peka varje steg mot rätt Runner. För redundans kör du en extra Runner och delar upp stegen mellan dem, eller har ett reserv-runbook vars steg pekar mot den andra Runnern.

## Projektets standard-Runner

Ett projekt kan göra en av sina egna Runners till sin standard, på samma sätt som det gör en Twilio-konfiguration till sin standard. Varje runbook-steg som inte väljer någon Runner körs då på den: Bash-, SSH- och kubectl-steg, och JavaScript-steg, som annars skulle köras på en global Runner. Detsamma gäller AI i varje kodrepository som inte väljer någon Runner i sina inställningar i Kod.

För att göra en Runner till standard går du till **Runbooks → Runbook-agenter**, öppnar menyn **⋯** på Runnerns rad, klickar på **Ange som projektstandard** och bekräftar med **Gör till projektstandard**. Eller öppna Runnern och slå på **Använd som projektstandard** på dess kort **Projektstandard**. Listan markerar standarden med **Projektstandard**, bredvid dess namn, och det gör även ett stegs rullgardinsmeny **Runner**, på dess första val. Ett projekt har en standard-Runner: att göra en annan Runner till standard ersätter den. **Sluta använda som projektstandard**, i samma meny, eller reglaget på Runnerns sida, slutar använda den.

Var ett steg som inte väljer någon Runner körs:

| Projektet | Ett JavaScript-steg | Ett Bash-, SSH- eller kubectl-steg |
| --- | --- | --- |
| Har en standard-Runner | Standard-Runnern | Standard-Runnern |
| Har ingen och använder globala Runners | En global Runner | Ingenstans: steget misslyckas och säger att det inte har någon Runner |
| Har ingen och använder inte globala Runners | Ingenstans: steget misslyckas och säger det | Ingenstans: steget misslyckas och säger att det inte har någon Runner |

Ett steg som har valt en Runner behåller den, vad standarden än är, och ett JavaScript-steg kan fortfarande själv välja **Global Runner**. Att ange en standard ändrar inget sparat steg.

Standarden är en av projektets egna Runners som kör runbook-steg: inte en global Runner, inte den Runner i klustret som Kubernetes-agenten installerade, och inte en med **Kör Runbooks** avstängt. Så länge en Runner är standarden förblir dess **Kör Runbooks** påslaget. När standarden inte är ansluten säger ett stegs rullgardinsmeny det, och ett steg på den väntar på den, som på vilken Runner som helst, tills dess claim timeout har gått.

Runbook-steg och kodrepositorier som inte väljer någon Runner använder standarden och flyttar med när en annan Runner blir standard. En AI-regel väljer sin egen Runner, och en ny regel startar på standarden.

## Driftanteckningar

### Tidsgränser

Två tidsgränser gäller för varje steg som körs på en Runner:

| Tidsgräns | Standard | Vad den styr |
| --- | --- | --- |
| **Tidsgräns för övertagande** | 2 minuter | Hur länge Workern väntar på att den valda Runnern tar jobbet. Om Runnern inte tar det i tid misslyckas steget på grund av tidsgräns, och runbooket fortsätter (eller stoppar, beroende på **Fortsätt vid fel**). |
| **Tidsgräns för körning** | 30 sekunder | Hur länge Runnern låter steget köra innan den stoppar det. Bash får `SIGKILL`; JavaScripts sandlåda rivs. |

Båda kan ställas in per steg. Öppna **Runbooks › ditt runbook › Steg**, fäll ut steget och ange **Tidsgräns för körning** och **Tidsgräns för övertagande** (i sekunder) under dess **Fler fält**. Lämna ett fält tomt för att använda standarden. Var och en accepterar 1 sekund till 1 timme; värden utanför det intervallet begränsas när steget körs.

Workerns sammanlagda väntefönster är `claim timeout + execution timeout + a few seconds`. Välj värden som passar steget.

Två saker att tänka på när du sänker claim timeout:

- Runnern ber om arbete i en pollningscykel (`ONEUPTIME_RUNNER_POLL_INTERVAL_MS`, 5 sekunder som standard). En claim timeout som är kortare än en cykel kan löpa ut innan en helt frisk Runner ens har sett jobbet, och steget misslyckas då med samma meddelande som en Runner som är offline ger.
- En Runner kör ett jobb i taget som standard (`ONEUPTIME_RUNNER_CONCURRENCY`). Medan ett långt steg upptar den väntar andra steg som pekar mot samma Runner ut sina egna claim timeouts. Om du höjer en execution timeout till minuter höjer du claim timeout i motsvarande grad på de steg som delar den Runnern, eller ger dem en annan Runner.

### Lease och heartbeat

```mermaid title="Ett jobb mellan OneUptime och dess Runner"
sequenceDiagram
    participant O as OneUptime
    participant R as Runner
    O->>O: Köa ett jobb för den här Runnern
    R->>O: Ta nästa jobb
    O-->>R: Jobbet med en lease på 30 sekunder
    loop Var 10:e sekund medan det körs
        R->>O: Förnya leasen
    end
    R->>O: Skicka resultatet
    O->>O: Registrera outputen och fortsätt körningen
```

När en Runner tar ett jobb får den en kort lease (30 sekunder som standard). Medan steget körs förnyar Runnern leasen var 10:e sekund. Om Runnern dör eller tappar nätverket mitt i ett skript löper leasen ut, och Workern markerar jobbet som `TimedOut` i stället för att vänta för evigt.

Bash-underprocesser avbryts **inte** automatiskt när leasen löper ut (en JavaScript-sandlåda får också köra klart om den någonsin gör det), men Workern slutar vänta på dem, och Runnern kan inte skicka in ett resultat när en annan har tagit över jobbet. Utforma skript så att de säkert kan köras igen om det är viktigt för dig att de körs exakt en gång.

### Om OneUptime Worker startar om mitt i ett steg

En runbook-körning körs på en Worker från början till slut, så en driftsättning eller en krasch kan avbryta den medan ett steg pågår. Vad som händer sedan beror på om körningen tas upp igen:

- **Den återupptas.** Den Worker som tar upp den hittar det jobb som ditt steg redan har skapat och **kopplar på sig det igen**. Den väntar på det jobbet i stället för att skicka en extra kopia av skriptet till din Runner. Om Runnern redan var klar används det registrerade resultatet som det är. Ett steg skickas högst en gång per körning till en Runner.
- **Den återupptas inte.** Om körningen aldrig tas upp igen markerar en städning den som `Failed` när den har passerat claim- och körningsfönstret för sitt aktuella steg, med ett meddelande som nämner steget. En körning blir aldrig hängande i `Running`.

Det enda detta inte kan berätta är hur långt ett skript kom innan Workern försvann. Ett steg som var mitt i körningen rapporteras som misslyckat med en anteckning om att det kanske har körts delvis: kontrollera målsystemet innan du kör runbooket igen.

### Ingen agent online

Om den valda Runnern är offline när steget körs väntar jobbet som `Pending` tills claim timeout har gått, och sedan misslyckas steget med "No runbook agent picked up this step before the wait window expired." Sidan **Runbook-agenter** är där du kontrollerar täckningen innan du kör ett runbook på riktigt. Ett steg på en global Runner misslyckas i stället med "No global Runner picked up this step before the wait window expired."

För att du ska få veta det innan ett runbook gör det får en Runners ägare, på dess sida, veta en gång när den går offline, efter 5 minuter utan heartbeat, och en gång när den är tillbaka. En Runner utan ägare meddelar Projektägarna. Varje person väljer hur hen får veta det med **Runbook-agentens status ändrades**, under **Användarinställningar → Aviseringsinställningar**: den är påslagen för e-post från början.

### Gräns för output

stdout och stderr tillsammans är begränsade till **50 KB** per steg. Längre output klipps av med en markör. Behöver du en fullständig logg skriver du den från skriptet till ditt logglager eller objektlager och visar URL:en med `echo`.

### Avbrytande

Att avbryta en runbook-körning, från körningssidan eller API:et, markerar direkt alla dess jobb i `Pending`, `Claimed` och `Running` som `Cancelled`. En Runner som redan är mitt i ett skript kör klart arbetet, men servern godtar inte resultatet, och inget senare steg i runbooket skickas ut.

### Samtidighet

Varje Runner kör ett jobb i taget som standard. Vill du tillåta fler sätter du `ONEUPTIME_RUNNER_CONCURRENCY` på containern, men tänk på att Runnern delar värden med allt annat som körs där.

## Miljövariabler

Runnern läser dessa vid start:

| Variabel | Krävs | Standard | Anteckningar |
| --- | --- | --- | --- |
| `ONEUPTIME_URL` | ja | — | Bas-URL:en till din OneUptime-instans, till exempel `https://oneuptime.yourdomain.com`. |
| `ONEUPTIME_RUNNER_ID` | ja | — | Runnerns ID från dess installationskommando. |
| `ONEUPTIME_RUNNER_KEY` | ja | — | Runnerns hemliga nyckel från dess installationskommando. |
| `ONEUPTIME_RUNNER_POLL_INTERVAL_MS` | nej | `5000` | Hur ofta Runnern ber om nya jobb. Ett värde under `1000` faller tillbaka till standarden. |
| `ONEUPTIME_RUNNER_HEARTBEAT_INTERVAL_MS` | nej | `60000` | Hur ofta Runnern rapporterar att den lever. Ett värde under `5000` faller tillbaka till standarden. |
| `ONEUPTIME_RUNNER_JOB_HEARTBEAT_INTERVAL_MS` | nej | `10000` | Hur ofta Runnern förnyar leasen för ett jobb som körs. Ett värde under `1000` faller tillbaka till standarden. |
| `ONEUPTIME_RUNNER_CONCURRENCY` | nej | `1` | Högsta antal samtidiga jobb på den här Runnern. |
| `ONEUPTIME_RUNNER_ENABLE_RUNBOOKS` | nej | — | Sätt till `false` för att få den här Runnern att sluta ta runbook-steg, oavsett vad instrumentpanelen säger. Den kan bara stänga av funktionen. |
| `ONEUPTIME_RUNNER_ENABLE_CODE_FIXES` | nej | — | Sätt till `false` för att få den här Runnern att sluta ta AI-kodfixar, även för ett kodrepository som väljer den. Repositoryt säger då att den här Runnern inte tar några. |
| `ONEUPTIME_RUNNER_ENABLE_AI_COMMANDS` | nej | — | Sätt till `false` för att få den här Runnern att sluta köra AI-åtgärdskommandon, oavsett vad instrumentpanelen säger. |

## Byta en agentnyckel

Om en nyckel läcker återställer du den. Den gamla nyckeln slutar fungera direkt.

:::steps
### Återställ nyckeln

Öppna Runnern från **Runbooks → Runbook-agenter**, klicka på **Återställ Runbook-agentnyckel** och bekräfta. Runnern slutar ansluta tills den har den nya nyckeln.

### Kör containern med den nya nyckeln

Kopiera det nya kommandot från Runnerns **Installationsinstruktioner**, ta bort den gamla containern och kör det nya kommandot på samma värd:

```bash
docker rm -f oneuptime-runner
```

### Kontrollera att den ansluter igen

Under **Runbooks → Runbook-agenter** går Runnerns **Status** tillbaka till **Ansluten** inom en minut.
:::

## Behörigheter

Hantering av agenter ligger i den befintliga behörighetsgruppen Runbooks:

- `CreateRunner`, `EditRunner`, `DeleteRunner`, `ReadRunner` — hantera agentposter.
- `RunbookAdmin`, `RunbookMember`, `RunbookViewer` (roller) — `RunbookAdmin` bygger runbooks, deras regler och de Runners de körs på, och kör dem. `RunbookMember` öppnar runbooks och deras körningar och kör dem — startar en körning, slutför eller hoppar över dess steg och avbryter den — men skapar, ändrar och tar inte bort något runbook eller någon Runner. `RunbookViewer` läser runbooks och deras körningar och kör ingenting. `RunbookAdmin` samlar alla detaljerade behörigheter ovan.
- Globala Runners hör inte till något projekt: bara en huvudadministratör lägger till, ändrar eller tar bort en, i administratörspanelen. Alla som kan läsa ett projekts Runners ser dem, och att stänga av **Använd globala Runners** kräver behörighet att redigera projektet.

Att utlösa ett runbook (och därmed skicka dess steg till Runners) kräver en roll som kör runbooks — `ProjectOwner`, `ProjectAdmin`, `ProjectMember`, `RunbookAdmin` eller `RunbookMember` — eller `CreateRunbookExecution`; att slutföra, hoppa över eller avbryta en körning godtar också `EditRunbookExecution`. En roll kör bara de runbooks som dess omfång når.

En Runners nyckel kan bara läsas av Projektägare, Projektadministratörer och Runbook-administratörer.

## API för agenter

För den nyfikne: Runnern använder dessa slutpunkter, monterade under `/runner-ingest`. Sökvägen från före sammanslagningen, `/runbook-agent-ingest`, betjänas fortfarande för agenter som ännu inte har driftsatts om, så att en serveruppgradering inte förstör dem. De autentiseras med Runnerns ID och nyckel i JSON-bodyn (`agentId` och `agentKey`) eller i headrarna `x-agent-id` och `x-agent-key`.

| Slutpunkt | Syfte |
| --- | --- |
| `POST /heartbeat` | Livstecken. Uppdaterar Runnerns senast sedd-tid, version och värdinformation och returnerar de funktioner som projektet har gett den. |
| `POST /claim-next-job` | Ta atomiskt det äldsta jobbet i `Pending` som riktas mot den här Runnerns ID. Returnerar `{ job: null }` när det inte finns något att göra. En global Runner tar i stället det äldsta steget som väntar på någon global Runner. |
| `POST /job/:jobId/heartbeat` | Förnya jobbets lease. Returnerar 404 när leasen har löpt ut eller jobbet är avslutat. |
| `POST /job/:jobId/result` | Skicka in det slutliga resultatet. Ignoreras om leasen redan har gått vidare. |
| `POST /disconnect` | Logga ut vid en ordnad avstängning. |

Du ska inte behöva anropa dem manuellt: Runner-containern gör det. De dokumenteras här så att du kan bygga en egen agent om du har en begränsning som vår inte passar.

## Felsökning

:::details Runnern fortsätter att visa Aldrig ansluten eller Frånkopplad
- Kontrollera containerns loggar med `docker logs oneuptime-runner` efter autentiserings- eller nätverksfel.
- Kontrollera att värden kan nå din OneUptime-URL, till exempel med `curl`.
- Kontrollera att ID och nyckel är kopierade utan blanksteg och att `ONEUPTIME_URL` är den adress du öppnar OneUptime på.

**Aldrig ansluten** betyder att Runnern aldrig har rapporterat in. **Frånkopplad** betyder att den har gjort det, men inte de senaste 5 minuterna.
:::

:::details Steg misslyckas med "No runbook agent picked up this step before the wait window expired."
Stegets Runner tog inte jobbet inom sin claim timeout. Kontrollera att Runnern är **Ansluten**, att **Kör Runbooks** är påslaget för den och att den inte är upptagen av ett långt steg: den kör ett jobb i taget om du inte höjer `ONEUPTIME_RUNNER_CONCURRENCY`. En claim timeout som är kortare än pollningsintervallet misslyckas på samma sätt.
:::

:::details Steg misslyckas med "The runbook agent stopped responding while this step was running."
Runnern tog jobbet och slutade sedan förnya sin lease: den kraschade, startade om eller tappade nätverket. Kontrollera att den är online och kontrollera sedan målsystemet innan du kör runbooket igen.
:::

:::details Runnern loggar "No capability is enabled"
Alla funktioner är avstängda för den här Runnern. Slå på **Kör Runbooks** på Runnerns sida i OneUptime. Den hämtar ändringen vid nästa heartbeat.
:::

:::details Ett steg misslyckas eftersom dess Runner inte får använda en hemlig variabel
Steget nämner en hemlig variabel som inte låter dess Runner använda den, så Runnern fick den inte och steget kördes inte. Felet nämner hemligheten och vad som ska ändras. Under **Runbooks → Inställningar → Globala variabler**, eller runbookens **Inställningar → Variabler**, lägger du till Runnern under **Dina Runners som får använda den**, eller slår på **Globala Runners får använda den** för ett steg på en global Runner. Eller välj en Runner som hemligheten tillåter.
:::

:::details Ett kubectl-steg misslyckas eftersom dess Runner är för gammal
Steget misslyckades med "This kubectl step runs a script, and this Runner is too old to run one, so it was not run." En Runner som är äldre än kubectl-skript kan inte köra ett. Ett Kubernetes-steg som flyttades till ett kubectl-skript vid uppgraderingen körs fortfarande på den som den åtgärd det skrevs som, tills dess skript eller kubeconfig ändras. Uppdatera Runnern, som [Håll agenten uppdaterad](#5-håll-agenten-uppdaterad) visar, och kör sedan runbooken igen.
:::

## Nästa steg

:::cards
- [Skriva ett runbook](/docs/runbooks/authoring): Skriv de steg som körs på din Runner.
- [Runbook-variabler](/docs/runbooks/variables): De värden och hemligheter som dina steg använder, och de Runners som får dem.
- [Runbook-konfiguration & säkerhet](/docs/runbooks/configuration): Gränser, behörigheter och härdning.
:::
