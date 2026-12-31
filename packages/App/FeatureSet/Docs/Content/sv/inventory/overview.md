# Inventarie – Översikt

Inventariet är en enda lista över allt OneUptime vet om din miljö: tjänster, värdar, Kubernetes-objekt, virtuella maskiner, nätverksenheter, molnresurser, IoT-enheter, serverlösa funktioner och de saker som inte skickar någon telemetri alls. Det mesta fyller sig självt utifrån det OneUptime redan bevakar. Du lägger till det som bevakning inte kan berätta: vad en sak är till för, vem som äger den, när garantin går ut. Sidan [Ordlista](/docs/introduction/glossary#det-du-övervakar) förklarar vad varje slags post i den är.

:::cards
- [Så hamnar objekt i inventariet](#så-hamnar-objekt-i-inventariet): Upptäckta, speglade eller tillagda av dig.
- [Hitta rätt](#hitta-rätt): Inventariets sidor och varje objekts egna sidor.
- [Se alla agenter i en lista](#se-alla-agenter-i-en-lista): Vad som har slutat skicka data, vad som är föråldrat och hur du får veta det.
- [Importera enheter från Esper](#importera-enheter-från-esper): Varje Android- och Apple-enhet som din Esper-tenant registrerar, alltid aktuell.
- [Importera enheter från Microsoft Intune](#importera-enheter-från-microsoft-intune): Varje Windows-dator, Mac, iPhone, iPad och Android-enhet som Intune hanterar, alltid aktuell.
- [Importera enheter från Workspace ONE UEM](#importera-enheter-från-workspace-one-uem): Varje telefon, surfplatta och dator som Workspace ONE hanterar, alltid aktuell.
- [Importera enheter från SOTI MobiControl](#importera-enheter-från-soti-mobicontrol): Varje robust enhet, telefon, surfplatta och dator som MobiControl hanterar, alltid aktuell.
- [Lägg till något manuellt](#lägg-till-något-manuellt): Ett API från tredje part, en extern databas eller en appliance.
- [Arkivera i stället för att radera](#arkivera-i-stället-för-att-radera): Sättet att städa listan som består.
:::

## Så hamnar objekt i inventariet

OneUptime bevakar redan din miljö för att övervaka den, så katalogen byggs utifrån det den observerar och inte utifrån det någon kom ihåg att skriva in. Varje objekt har en källa, och källan avgör vem som äger objektet: om du kan redigera det och om det kan försvinna av sig självt.

```mermaid title="Tre vägar in i en lista"
flowchart TB
    T["Din<br/>telemetri"] -->|"Upptäckt"| I["Inventarie: ett objekt<br/>per sak, med en<br/>stabil identitetsnyckel"]
    R["OneUptimes<br/>pollare"] -->|"Speglat var<br/>15:e minut"| I
    Y["Saker utan<br/>telemetri"] -->|"Tillagt av dig"| I
    I --> L["Alla objekt, Topologi<br/>och objektsidorna"]
    I --> X["Anpassade fält,<br/>CSV-exporten och API:t"]
```

| Källa | I API:t | Var det kommer ifrån | Hur länge det stannar |
| --- | --- | --- | --- |
| **Upptäckt** | `discovered` | OpenTelemetry-resursattribut, lästa när telemetri kommer in: en tjänst, en värd, ett Kubernetes-objekt eller en virtuell maskin som skickar telemetri. | Registreras på nytt med varje batch. Tas bort när det har varit tyst längre än fönstret för sin typ, eller arkiveras om du har skrivit något på det (se nedan). |
| **Speglat** | `inventory` | En post som en OneUptime-pollare underhåller: nätverksenheter, molnresurser, IoT-enheter, serverlösa funktioner, RUM-applikationer, Docker-värdar, Podman-värdar och de enheter som en MDM-anslutning importerar. Kopieras var 15:e minut. En hanterad enhet kopieras varje gång dess anslutning läses. | Så länge posten finns. Radera posten, så försvinner objektet med den, eller arkiveras om du har skrivit något på det. |
| **Tillagt av dig** | `manual` | Tillagt av dig, för något OneUptime inte kan se: ett API från tredje part, en databas som en leverantör sköter, en appliance i ett rack. | Tills du raderar det. Inget får det att löpa ut. |

Ett upptäckt eller speglat objekt kan inte byta namn eller få en annan typ: källan skulle skriva över ändringen vid nästa genomgång. Objektets sida **Inställningar** berättar i stället var en bestående ändring ska göras. Det du alltid kan lägga till på vilket objekt som helst, oavsett källa, är värden i anpassade fält: se [Anpassade inventariefält](/docs/inventory/custom-fields).

### Hur länge ett tyst objekt stannar

Ett upptäckt objekt har ett hjärtslag. Varje gång telemetri kommer in för det flyttas tidpunkten då det senast sågs fram, och listans kolumn **Status** visar hur nyligen det var. Detsamma gäller en hanterad enhet: varje gång den checkar in hos sin MDM. Andra speglade objekt och de du har lagt till har inget hjärtslag, så deras status förblir tom i stället för att larma.

| Status | Vad det betyder |
| --- | --- |
| **Live** | Sett under de senaste 30 minuterna. |
| **Nyligen** | Sett under det senaste dygnet. |
| **Inaktuell** | Inte sett på mer än ett dygn. Sidan **Tystnat** listar dem. |

Var tredje timme tar OneUptime bort de upptäckta objekt som har varit tysta längre än fönstret för sin typ, även de arkiverade. Ett objekt som innehåller något du har skrivit (ett värde i ett anpassat fält, en beskrivning eller en relation som du har lagt till via API:et) arkiveras i stället, och är tillbaka i listan så snart det kommer telemetri för det igen. Speglade objekt och de du har lagt till tas aldrig bort på det här sättet.

| Typ av objekt | Tas bort efter så här lång tid utan telemetri |
| --- | --- |
| Poddar, deployments, Proxmox-gäster, OpenStack-instanser och virtuella VMware-maskiner | 1 dag |
| Kubernetes-noder och -namnrymder, Proxmox-noder, OpenStack-hypervisorer, VMware-värdar, -kluster och -datalager, samt de databaser och fjärrtjänster som dina traces anropar | 7 dagar |
| Tjänster, värdar, Kubernetes-, Proxmox- och Ceph-kluster, OpenStack-moln, lagringsarrayer, vCenters, XCP-ng-pooler och Docker Swarm-kluster | 30 dagar |

En relation som OneUptime har upptäckt tas bort när den inte har setts igen på 30 dagar.

## Hitta rätt

Öppna **Produkter → Resurser → Inventarie**. Sidomenyn har de här sidorna. **Efter källa**, **Inställningar**, **Hjälp** och **Avancerad** är hopfällda från början: klicka på en sektions rubrik för att öppna den.

| Sida | Vad du hittar där |
| --- | --- |
| **Översikt** | Hur många objekt du har, vad de är, hur många som har tystnat och vad som lades till senast. |
| **Alla objekt** | Alla objekt. Sök på namn, beskrivning eller identitetsnyckel, avgränsa listan efter typ, källa, status, var ett objekt finns eller anpassat fält, och lägg till ett objekt manuellt. |
| **Flotta** | Varje agent, insamlare, anpassad sond, Runner och anslutning som du har satt upp, med status och version: [Se alla agenter i en lista](#se-alla-agenter-i-en-lista). |
| **Hanterade enheter** | Dina MDM-anslutningar – Esper, Microsoft Intune, Workspace ONE UEM och SOTI MobiControl – och varje enhet som de importerar, med dess status, grupp, modell och operativsystem. |
| **Topologi** | Hur objekten hänger ihop: tjänster, vad de anropar, och de värdar, poddar och enheter de körs på. |
| **Tystnat** | De objekt som inget har hörts från på mer än ett dygn: upptäckta objekt som inte har skickat någon telemetri och enheter som har slutat checka in hos sin MDM. |
| **Efter källa** | Objekten från en källa: **Upptäckt**, **Speglat** eller **Tillagt av dig**. |
| **Inställningar → Anpassade fält** | De fält ditt projekt för på varje objekt. |
| **Hjälp → Dokumentation** | En kort guide till inventariet, med de typer av objekt det känner igen. |
| **Avancerad → Arkiverad** | De objekt du har arkiverat. Återställ dem härifrån. |

Öppna ett objekt, så har dess egen sidomeny objektets **Översikt** (typ, källa och status, och varje attribut som har observerats på det), dess **Anslutningar** och dess **Anpassade fält**; dess **Loggar**, **Spår**, **Mätvärden**, **Profiler** och **Undantag**; och dess **Incidenter**, **Larm** och **Schemalagt underhåll**. Under **Avancerad** finns dess **Inställningar**, dess **Granskningsloggar** och **Ta bort objekt**. Telemetrisidorna visar det som objektet självt har skickat. Incidenterna, larmen och underhållshändelserna är de som hör till den länkade resurs som objektet står för — en tjänst, värd, ett Kubernetes-, Proxmox-, Ceph- eller Docker Swarm-kluster, en Docker- eller Podman-värd, en vCenter, en XCP-ng-pool, ett OpenStack-moln, en lagringsenhet, en databas eller en molnresurs; på alla andra objekt talar de sidorna om vilken resurs du ska titta på i stället.

### Var ett objekt finns

Under namnet visar **Alla objekt** var varje objekt finns: en VMware-VM:s ESXi-värd och kluster, en ESXi-värds kluster och datacenter, en pods namnrymd och kluster. Filtren **Kluster**, **Värd** och **Datacenter** avgränsar listan till objekten i ett eller flera av dem: varje VM på `esx-node-07`, varje värd i `cluster-alpha`. Varje filter listar platserna där dina objekt finns, med hur många objekt som finns på varje plats; skriv ett namn för att hitta en bland tusentals.

| Filter | Matchar |
| --- | --- |
| **Kluster** | Virtuella VMware-maskiner och ESXi-värdar efter deras vSphere-kluster, Proxmox-noder och -gäster efter deras Proxmox-kluster, och Kubernetes-namnrymder, -noder, -poddar och -deployments efter deras Kubernetes-kluster |
| **Värd** | Virtuella VMware-maskiner efter deras ESXi-värd, och OpenStack-instanser efter deras hypervisor |
| **Datacenter** | Virtuella VMware-maskiner, ESXi-värdar, kluster och datalager efter deras vSphere-datacenter |

OneUptime besvarar filtren över alla objekt, inte bara över sidan du tittar på, så antalet och varje sida stämmer överens hur många objekt du än har. Med **är inte** behålls de objekt som inte finns på någon sådan plats, och filtren kan kombineras med varandra och med **Typ**: VM:arna i ett kluster i ett datacenter.

### Tillgångsdetaljer

En värd eller en nätverksenhet har ett kort **Tillgångsdetaljer** som beskriver båda på samma sätt: värdnamn, IP-adress, MAC-adress, serienummer, tillverkare, modell, firmwareversion, operativsystem, OS-version, enhetstyp och plats. Kortet för en Android-enhet har också dess säkerhetspatchnivå, från Android-agenten eller dess MDM. Det visar också om patchen är **Föråldrad**, som kolumnen **Säkerhetspatchnivå** gör, och hur många dagar gammal den är. En uppgift som inget har rapporterat står som **Okänd**, och kortet förklarar varför det är så och hur de okända fylls i: en enhet som inte rapporterar dem över SNMP, en enhet som inte har lästs ännu, eller en Meraki-enhet vars dashboard har dem.

- En värds uppgifter kommer från resursattributen i dess telemetri: dess IP- och MAC-adresser, arkitektur och operativsystem från början, och dess serienummer, märke, modell och firmware när du stämplar på dem.
- En nätverksenhets uppgifter kommer från dess SNMP-pollning, dess roll och dess plats. Det som dess pollning inte har läst kommer från discovery: den senaste skanningen av dess adress, en routers ARP-tabell eller dess sonds DNS-uppslag. En enhet utan ENTITY-MIB, som en Meraki MX, får ändå sitt märke, sin modell och sitt operativsystem från sin systembeskrivning och sin MAC-adress från sina egna portar. Dess IP-adress visas aldrig som dess värdnamn.
- En Meraki-enhet hämtar också det som dess pollning lämnar tomt från Meraki-dashboarden, bland annat dess serienummer, modell och firmware, när en [Meraki-anslutning](/docs/monitor/network-traffic#cisco-meraki-utan-netflow) läser dess organisation.

I **Alla objekt** hittar du de Android-enheter som behöver åtgärdas. Filtret **Säkerhetspatchnivå** listar de enheter som står som **Föråldrad**, vars säkerhetspatchnivå är äldre än 90 dagar, samma regel som larmet Security Patch Out of Date i en [värdmonitor](/docs/monitor/host-monitor) läser. Filtret **Agentbehörigheter** listar de enheter där [Android-agenten](/docs/telemetry/android-agent) fortfarande saknar READ_LOGS, READ_DROPBOX_DATA eller åtkomst till användningsdata. Båda har en kolumn med samma namn, dold tills du slår på den, och den följer med i CSV-exporten. Bredvid dem har kolumnen **MDM-ID** det id som en enhets MDM känner den under, till exempel det Esper-id som `espercli secureadb connect --device` tar.

Kortet visar var varje uppgift kom ifrån och när. Den källa som de flesta uppgifterna delar, som en värds collector, en nätverksenhets egen SNMP-pollning eller den discovery-skanning som läste den, nämns en gång, under uppgifterna. Varje annan källa, som en routers ARP-tabell eller ett värde som sparats på enheten, nämns under sin uppgift. Ett värde som har sparats på en nätverksenhet ersätts aldrig av det som discovery läser, och när de två skiljer sig visar kortet båda.

En nätverksenhets kort har en knapp **Uppdatera** för den som får redigera nätverksenheter. Den läser enheten igen nu: dess sond pollar den inom en minut, och dess Meraki-anslutning läser organisationen igen. Kortet säger när den nya avläsningen har kommit in, eller att sonden inte kunde nå enheten, och objektet kopieras från enheten så snart avläsningen har kommit in.

Samma uppgifter är kolumner i listan **Alla objekt**, dolda tills du slår på dem, och de följer med i dess CSV-export. [Exportera till en CMDB](/docs/inventory/cmdb-sync#tillgångsdetaljer) listar deras nycklar.

### Anslutningar

Ett objekts sida **Anslutningar** listar dess grannar i båda riktningarna, grupperade i **Anrop**, **Anropad av**, **Körs på** och **Relaterat**. Varje grupp visar sin totalsumma (en grupp med fler än 100 000 anslutningar visar ”100 000+”), och **Visa mer** bläddrar igenom resten, så att ett upptaget kluster, en upptagen namnrymd eller nod visar varje anslutning i stället för bara de första. Sidan är inte begränsad till ett tidsintervall: den tar med relationer som har lagts till manuellt via API:t och grannar som har arkiverats. En granne som inte längre finns i inventariet visas med sin nyckel.

## Se alla agenter i en lista

**Flotta** visar allt du har installerat eller anslutit för att data ska nå OneUptime: agenter och insamlare, det en sond läser utan agent, anpassade sonder, Runners, AI-agenter samt moln-, säkerhets- och dataanslutningar. Det som kräver åtgärd står först: det som har slutat skicka data och det som rapporterar ett fel. En server med två agenter, till exempel värdens insamlare och Docker-agenten, har en rad för var och en, eftersom var och en kan stanna för sig.

- **Hitta en bland tusentals.** Begränsa listan efter status och typ, eller sök på namn, typ eller version. Sidans adress behåller det du valde, så du kan spara den som bokmärke eller skicka den till någon.
- **Håll versionerna aktuella.** **Uppdatering tillgänglig** visar det som kör en äldre version än den nyaste som OneUptime känner till. **Uppgradera** visar stegen, och du utför dem där agenten körs.
- **Ta reda på varför en är tyst.** **Felsök** visar när den senast sågs, dess senaste fel och vad du ska kontrollera.

### Få veta när en agent slutar skicka data

En monitor räcker för alla agenter av ett slag. För dina värdar:

1. Öppna en värd, vilken som helst, under **Produkter → Infrastruktur → Värdar** och gå till **Rekommendationer**.
2. Välj **Flottövergripande (Alla värdar)**, så att en monitor täcker varje värd, även dem du lägger till senare.
3. Välj **Host Stopped Reporting**, välj vem som ska larmas och skapa den.

Varje värd som inte skickar något på 10 minuter öppnar då en egen incident eller ett eget larm, som löses när dess data är tillbaka. Samma sak fungerar för Kubernetes-, Proxmox-, Ceph- och Docker Swarm-kluster, Docker- och Podman-värdar, vCenter, OpenStack-moln, lagringsarrayer, XCP-ng-pooler (**Pool Disconnected**) och databaser (**Engine Metrics Stopped**).

Resten övervakas på andra sätt:

| Vad som har stannat | Vem som får veta det |
| --- | --- |
| En anpassad sond | Dess ägare, efter ungefär 3 minuter, och igen när den är tillbaka. För att larmas lägger du till en [sondstatusmonitor](/docs/monitor/probe-status-monitor). |
| En Runner | Dess ägare, efter 5 minuter, och igen när den är tillbaka. |
| Infrastrukturagenten | Den som dess [server- / VM-monitor](/docs/monitor/server-monitor) larmar, efter 3 minuter. |
| En moln-, säkerhets- eller dataanslutning | Ingen. Flotta visar den först, och [Inställningarnas hälsa](/docs/introduction/home#inställningarnas-hälsa) har den i sin lista. |

En sond eller en Runner utan ägare meddelar Projektägarna.

## Importera enheter från Esper

Anslut en Esper-tenant, så finns varje enhet som den registrerar i inventariet: dess Android-enheter, även de vars app aldrig har startat, och dess iPhone, iPad och Apple TV. Varje enhet är en värd, med det som bara Esper vet om den: dess grupp, dess operativsystem och byggnummer, dess serienummer och IMEI, dess batteri och lagring samt, för en Android-enhet, dess säkerhetspatchnivå och installerade appar. Esper skickar ingenting av sig självt, så OneUptime läser den enligt ett schema: enheterna var 15:e minut och varje Android-enhets appar var 6:e timme.

:::steps
### Skapa en API-nyckel i Esper

Skapa en nyckel i Esper-konsolen under API Key Management. OneUptime läser bara, så det räcker med nyckeln för en användare vars Esper-roll får läsa enheter, grupper och appar. En nyckel slutar fungera så snart den ersätts eller dess användare tas bort.

### Anslut tenanten

Gå till **Produkter → Resurser → Inventarie** och sedan till **Hanterade enheter**, klicka på **Anslut MDM** och välj **Esper**. Ange **Tenant**, namnet före `.esper.cloud` i adressen till din Esper-konsol (`acme` för `acme.esper.cloud`), och **API-nyckel**. Under **Fler fält** finns anslutningens namn och hur ofta den läses.

### Kontrollera den första läsningen

**Anslut** testar nyckeln innan något sparas: den visar hur många enheter en läsning kommer att importera, eller vad som är fel och hur du åtgärdar det. Den första läsningen startar inom en minut, och anslutningens rad visar hur den gick.
:::

| Vad Esper rapporterar | Var det visas |
| --- | --- |
| Modell, tillverkare, serienummer, operativsystem och dess version, byggnummer samt IP- och MAC-adresser | Enhetens kort **Tillgångsdetaljer** och kolumnerna i **Alla objekt** |
| Status, senaste incheckning, grupp, säkerhetspatchnivå, IMEI, batteri, lagring och Esper-agent | Enhetens kort **Esper** och listan **Enheter** under **Hanterade enheter** |
| Appar och deras versioner | Enhetens lista **Installerade appar** |
| Dess Esper-enhets-id | Kolumnen **MDM-ID** i **Alla objekt** |

### En enhet, inte två

En app eller Android Agent som skickar telemetri från en enhet blir ett och samma objekt som den enhet Esper importerar, när den namnger enheten på samma sätt som Esper gör. Sätt de här resursattributen från den hanterade konfiguration som Esper fyller i på varje enhet:

| Resursattribut | Värde i hanterad konfiguration | Vad det är |
| --- | --- | --- |
| `host.name` | `${esper.deviceName}` | Enhetens namn i Esper, till exempel `ESP-ID-AAAAW`. Krävs. |
| `host.serial_number` | `${esper.serialNumber}` | Enhetens serienummer. Valfritt. |

OneUptime hittar en enhets objekt efter dess namn i Esper och sedan efter dess serienummer, och skapar ett bara när inget matchar. Android Agent sätter båda utifrån sina inställningar `device_name` och `device_serial`, och [Android-konfiguration](/docs/rum/android-setup#importera-flottan-från-esper) visar en apps hanterade konfiguration.

### När en enhet tystnar eller lämnar Esper

En Android-enhet som inte har checkat in på 30 minuter är **Offline** och visar hur länge sedan den senast gjorde det; en iPhone, iPad eller Apple TV, som checkar in när Apples push-tjänst väcker den, ofta med timmar emellan, är **Offline** efter ett dygn. Objektets **Status** följer enhetens senaste incheckning, eller dess telemetri när den är nyare, så en enhet som har varit tyst i ett dygn finns på sidan **Tystnat**.

En enhet som tas bort från Esper markeras som **Borttagen**, och dess objekt arkiveras: det försvinner från listan och väntar under **Avancerad → Arkiverad**. En enhet som kommer tillbaka till Esper kommer tillbaka till listan. 30 dagar efter att den försvann raderas enheten, och dess objekt likaså, såvida inte telemetri också rapporterar det eller du har skrivit något på det. Ett objekt som du har skrivit på ligger kvar under **Avancerad → Arkiverad** tills du raderar det. Om enheten senare kommer tillbaka till Esper är objektet dess igen, tillbaka i listan med allt du skrev.

### Få ett larm när en enhet slutar checka in

Under **Hanterade enheter** klickar du på **Konfigurera larm** på anslutningens rad och skapar **Esper Android Device Stopped Checking In** och **Esper Apple Device Stopped Checking In**. Den första öppnar ett larm för varje Android-enhet som inte har checkat in hos Esper på mer än en timme, den andra för varje Apple-enhet efter mer än ett dygn, vart och ett namngivet efter enheten och löst så snart den checkar in igen.

Varje läsning av anslutningen registrerar som mätvärdet `oneuptime.managed_device.check_in.age` hur många minuter sedan varje enhet senast checkade in, och monitorn kontrollerar varje enhets senaste värde var 5:e minut. En enhet som också kör Android Agent lämnas åt **Host Stopped Reporting**, så den larmar aldrig två gånger, och en enhet som tagits bort från Esper löser sitt larm. En läsning som misslyckas registrerar ingenting om enheterna, så inget av deras larm öppnas eller löses förrän en läsning lyckas igen. Höj monitorns tröskel för en flotta som stängs av på natten.

Skapa också **Esper Security Patch Out of Date**, så öppnar varje Android-enhet vars säkerhetspatchnivå enligt Esper är mer än 90 dagar gammal ett eget larm, som löses när enheten har uppdaterats. Varje läsning registrerar som mätvärdet `oneuptime.managed_device.security_patch.age` hur många dagar gammal varje Android-enhets patchnivå är. En enhet som kör Android Agent lämnas åt sin värds **Security Patch Out of Date**, så den larmar aldrig två gånger.

Skapa också **Esper Low Battery** och **Esper Storage Nearly Full**: varje enhet vars batteri enligt Espers senaste läsning är under 20 % öppnar ett eget larm, och det gör även varje enhet vars lagring är mer än 90 % full, och varje larm löses när enheten har laddats eller har utrymme igen. Varje läsning registrerar båda, som mätvärdena `oneuptime.managed_device.battery.level` och `oneuptime.managed_device.storage.used`. En enhet som kör Android Agent lämnas åt sin värds **Low Battery** och **Storage Nearly Full**, som larmar vid samma nivåer, så den larmar aldrig två gånger.

En enhets larm finns också på dess objekt: enhetens kort **Esper** listar de incidenter och larm som är öppna om den, vart och ett med en länk till sin sida, och sidorna **Larm** och **Incidenter** för en enhet som Android Agent inte rapporterar listar vartenda ett som dess anslutnings monitorer har utlöst om den.

### Få ett larm när anslutningen inte längre läses

Skapa **Esper Connection Stopped Reading**, så öppnar anslutningen ett eget larm så snart ingen läsning av den har lyckats på så länge som dess rad väntar innan dess **Status** visar **Inaktuell**: tre av dess läsintervall och tio minuter till, och aldrig under en halvtimme, alltså 55 minuter vid standardintervallet 15. Dess första felsökningssteg listar anslutningens senaste värden, vart och ett med felet som dess läsning misslyckades med, och den första läsning som lyckas löser larmet. Varje läsning, och varje läsning som anslutningen står i tur för, registrerar som mätvärdet `oneuptime.managed_device.connection.read.age` hur många minuter det har gått sedan en lyckades. Monitorn väntar så länge som anslutningens läsintervall anger när du skapar den. Stänger du av anslutningen löses larmet den hade öppet, eftersom ingenting är försenat för en anslutning som är avstängd, och larmen för dess enheter förblir som de är tills den läser igen. Tar du bort anslutningen löses det som monitorerna som bara läser den hade öppet, och deras övervakning stängs av.

## Importera enheter från Microsoft Intune

Anslut en Microsoft Intune-tenant, så finns varje enhet som Intune hanterar i inventariet: dess Windows-datorer, Mac-datorer, iPhone, iPad, Android-enheter och Linux-maskiner. Varje enhet är en värd, med det som Intune vet om den: dess kategori, dess operativsystem och dess version, dess serienummer och IMEI, dess efterlevnad, ägarskap och registrering, dess lagring och de appar som Intune har hittat på den. Intune skickar ingenting av sig självt, så OneUptime läser den enligt ett schema: enheterna var 15:e minut och varje enhets appar var 6:e timme.

:::steps
### Registrera en app i Microsoft Entra

Öppna `App registrations` i administrationscentret för Microsoft Entra och klicka på `New registration`. Ge den ett namn, behåll `Accounts in this organizational directory only` och registrera den. Dess sida `Overview` visar de två ID:n som OneUptime frågar efter: `Application (client) ID` och `Directory (tenant) ID`.

### Låt den läsa enheterna i Intune

Under `API permissions` klickar du på `Add a permission`, sedan `Microsoft Graph`, sedan `Application permissions`, och lägger till `DeviceManagementManagedDevices.Read.All`. Klicka sedan på `Grant admin consent`, vilket bara en administratör för tenanten kan göra. Den enda behörigheten är allt OneUptime behöver: den listar enheterna och de appar som Intune har hittat på dem, och kan inte ändra något.

### Skapa en klienthemlighet

Under `Certificates & secrets` klickar du på `New client secret` och kopierar dess `Value`, inte dess `Secret ID`: Microsoft visar värdet en gång. En hemlighet slutar fungera när den löper ut, så skapa en ny innan dess och ange den när du redigerar anslutningen.

### Anslut Intune-tenanten

Gå till **Produkter → Resurser → Inventarie** och sedan till **Hanterade enheter**, klicka på **Anslut MDM** och välj **Microsoft Intune**. Ange **Tenant-ID**, **Program-ID (klient)** och **Klienthemlighet**. Om tenanten finns i ett moln för den amerikanska regeringen väljer du det som **Moln** under **Fler fält**. **Anslut** testar appregistreringen innan något sparas: den säger hur många enheter en läsning kommer att importera, eller vad som är fel och hur du åtgärdar det.
:::

En enhet checkar in hos Intune ungefär var åttonde timme, och dess senaste incheckning är när den senast gjorde det: en enhet som inte har gjort det på ett dygn är **Offline**. Dess appar är de som Intune har hittat på den, som Microsoft Graph bara listar i sin betaversion: för en personlig enhet de appar som Intune hanterar. Grupperna i Intune är Microsoft Entra-grupper, som den här behörigheten inte läser, så en enhets grupp är dess enhetskategori. Ingenting om en enhets användare läses.

Intune namnger en enhet med det namn dess ägare gav den, så två enheter kan ha samma namn: varje iPhone som ingen har bytt namn på heter `iPhone`. Inventariet sätter serienumret efter ett namn som en annan enhet också har, oavsett vilken MDM de kommer från: `iPhone (F2LXK1ABCD)`. Så snart ingen annan enhet har namnet heter enheten bara det igen.

För att få ett larm när en enhet slutar checka in klickar du på **Konfigurera larm** på anslutningens rad och skapar **Intune Device Stopped Checking In**. Den öppnar ett larm för varje enhet som inte har checkat in hos Intune på mer än ett dygn, namngivet efter enheten. En bärbar dator som är avstängd under en helg ser likadan ut, så höj monitorns tröskel om ett dygn är för kort för dina. **Intune Security Patch Out of Date** larmar för varje Android-enhet vars säkerhetspatchnivå är mer än 90 dagar gammal, som Espers mall gör. **Intune Low Battery**, **Intune Storage Nearly Full** och **Intune Connection Stopped Reading** larmar som Espers mallar gör. Intune känner bara till batteriet i en iPhone eller en iPad, som det var när den senast checkade in, så **Intune Low Battery** larmar om dem.

## Importera enheter från Workspace ONE UEM

Anslut en Workspace ONE UEM-server, så finns varje enhet som den hanterar i inventariet: dess iPhone, iPad, Mac-datorer, Windows-datorer, Android-enheter och Linux-maskiner. Varje enhet är en värd, med det som Workspace ONE vet om den: dess organisationsgrupp, dess operativsystem och dess version, dess modell, serienummer och IMEI, dess efterlevnad, registrering och ägarskap, dess batteri, lagring och minne, och dess appar. Workspace ONE skickar ingenting av sig självt, så OneUptime läser den enligt ett schema: enheterna var 15:e minut och varje enhets appar var 6:e timme.

:::steps
### Skapa en skrivskyddad roll

Gå till `Accounts`, sedan `Administrators`, sedan `Roles` i Workspace ONE UEM-konsolen och klicka på `Add Role`. Under `API`, sedan `REST`, väljer du `Read` för `Devices` och för `Apps`, och inget annat. Den rollen är allt OneUptime behöver: den listar enheterna och deras appar, och kan inte ändra något.

### Skapa en OAuth-klient

Gå till `Groups & Settings`, sedan `Configurations`, sedan `OAuth Client Management`, och klicka på `Add`. Välj den organisationsgrupp vars enheter OneUptime läser, och ge klienten rollen du skapade. Kopiera dess `Client ID` och dess `Client Secret`: Workspace ONE visar hemligheten en gång.

### Anslut servern

Gå till **Produkter → Resurser → Inventarie** och sedan till **Hanterade enheter**, klicka på **Anslut MDM** och välj **Workspace ONE UEM**. Ange **REST API-URL**, som `Groups & Settings`, `All Settings`, `System`, `Advanced`, `API`, `REST API` visar, till exempel `https://as1234.awmdm.com`. Behåll **OAuth-klient** under **Logga in med**, ange **Klient-ID** och **Klienthemlighet**, och välj **Region** för ditt datacenters tokentjänst. **Anslut** testar klienten innan något sparas: den säger hur många enheter en läsning kommer att importera, eller vad som är fel och hur du åtgärdar det. En sparad inloggningsuppgift skickas bara till den adress den angavs för: ändras regionen måste den anges igen.
:::

En Workspace ONE-server i egen drift har ingen tokentjänst: välj **Administratörskonto** under **Logga in med**, och ange **Användarnamn** och **Lösenord** för en administratör med den skrivskyddade rollen samt **REST API-nyckel** från samma REST API-inställningar, där basautentisering måste vara tillåten. OneUptime Cloud läser bara servrar på det publika internet, så en server i ett privat nätverk läses av en självhostad OneUptime.

En enhet rapporterar till Workspace ONE enligt sitt eget schema, en iPhone med timmar emellan, så en enhet som inte har gjort det på ett dygn är **Offline**. En enhet som inte längre är registrerad utelämnas. En enhet namnges med det namn den rapporterar, inte med sitt visningsnamn, som Workspace ONE bildar av användarens namn, och ingenting om en enhets användare läses. Varje begäran räknas mot tenantens dagliga API-kvot, så en läsning läser apparna för högst 25 enheter, och nästa läsning för de följande.

En app eller Android Agent som skickar telemetri från en enhet blir ett och samma objekt som den via enhetens serienummer: sätt Android Agents inställning `device_serial` till uppslagsvärdet `{DeviceSerialNumber}` i dess hanterade konfiguration.

För att få ett larm när en enhet slutar checka in klickar du på **Konfigurera larm** på anslutningens rad och skapar **Workspace ONE Device Stopped Checking In**. Den öppnar ett larm för varje enhet som inte har rapporterat till Workspace ONE på mer än ett dygn, namngivet efter enheten. **Workspace ONE Security Patch Out of Date** larmar för varje Android-enhet vars säkerhetspatchnivå är mer än 90 dagar gammal, som Espers mall gör. **Workspace ONE Low Battery**, **Workspace ONE Storage Nearly Full** och **Workspace ONE Connection Stopped Reading** larmar som Espers mallar gör. En enhet som Workspace ONE säger är ansluten till ström, i sin laddare eller docka, hålls utanför **Workspace ONE Low Battery**, och ett larm den hade öppet löses.

## Importera enheter från SOTI MobiControl

Anslut en SOTI MobiControl-server, i SOTI:s moln eller i egen drift, så finns varje enhet som den hanterar i inventariet: dess robusta Android-enheter, telefoner, surfplattor och skannrar, dess iPhone, iPad och Mac-datorer, och dess Windows- och Linux-datorer. Varje enhet är en värd, med det som MobiControl vet om den: dess enhetsgrupp, dess operativsystem och dess version, dess modell, serienummer och IMEI, dess efterlevnad, dess agent, dess batteri, lagring och minne, och dess installerade program. MobiControl skickar ingenting av sig självt, så OneUptime läser den enligt ett schema: enheterna var 15:e minut och varje enhets appar var 6:e timme.

:::steps
### Skapa en skrivskyddad MobiControl-användare

Lägg till en av MobiControls egna användare i MobiControl-webbkonsolen, inte en SOTI Identity-användare. Tillåt `Web Console Access` och `View Installed Applications` i dess allmänna behörigheter och inget annat, och ge den `View Groups` på de enhetsgrupper som OneUptime läser. Den användaren är allt OneUptime behöver: den kan se enheterna och deras appar, och inte ändra något.

### Skapa en API-klient

Gå till `Global Settings`, sedan `Services`, sedan `API Client` i webbkonsolen och lägg till en. Kopiera dess `Client ID` och dess `Client Secret`: MobiControl visar hemligheten en gång. En server som är äldre än MobiControl 2024.0 skapar en på servern med `MCAdmin.exe APIClientAdd -n:OneUptime`.

### Anslut MobiControl-servern

Gå till **Produkter → Resurser → Inventarie** och sedan till **Hanterade enheter**, klicka på **Anslut MDM** och välj **SOTI MobiControl**. Ange **Server**, adressen till din webbkonsol utan `/MobiControl`, till exempel `https://acme.mobicontrolcloud.com`, och API-klientens **Klient-ID** och **Klienthemlighet**, sedan användarens **Användarnamn** och **Lösenord**. **Anslut** testar inloggningen innan något sparas: den säger hur många enheter en läsning kommer att importera, eller vad som är fel och hur du åtgärdar det.
:::

En MobiControl-agent håller en aktiv anslutning till sin server, så en enhet vars agent är ansluten är online, och en vars agent inte har varit ansluten på 30 minuter är **Offline**. En iPhone, iPad eller Mac checkar in via Apples push-tjänst, med timmar emellan, och är **Offline** efter ett dygn. En enhet som en administratör har inaktiverat är **Inaktiverad**, och en som håller på att avregistreras utelämnas. OneUptime Cloud läser bara servrar på det publika internet, så en server i ett privat nätverk läses av en självhostad OneUptime. Ingenting om en enhets användare läses.

En app eller Android Agent som skickar telemetri från en enhet blir ett och samma objekt som den via enhetens serienummer: sätt Android Agents inställning `device_serial` till makrot `%SERIALNUM%` i dess hanterade konfiguration.

För att få ett larm när en enhet slutar checka in klickar du på **Konfigurera larm** på anslutningens rad och skapar **SOTI Device Stopped Checking In** och **SOTI Apple Device Stopped Checking In**. Den första öppnar ett larm för varje Android-, Windows- eller Linux-enhet vars agent inte har varit ansluten på mer än en timme, och den andra för varje Apple-enhet som inte har checkat in på mer än ett dygn, vart och ett namngivet efter enheten. **SOTI Security Patch Out of Date** larmar för varje Android-enhet vars säkerhetspatchnivå är mer än 90 dagar gammal, som Espers mall gör. **SOTI Low Battery**, **SOTI Storage Nearly Full** och **SOTI Connection Stopped Reading** larmar som Espers mallar gör. En Android-enhet som MobiControl säger laddas hålls utanför **SOTI Low Battery**, och ett larm den hade öppet löses.

## Lägg till något manuellt

Lägg till ett objekt för något som OneUptime aldrig kommer att se på egen hand, så att ett beroende slutar någonstans på riktigt och saken kan bära dina anpassade fält.

:::steps
### Öppna Alla objekt

Gå till **Produkter → Resurser → Inventarie** och sedan till **Alla objekt**.

### Lägg till objektet

Klicka på **Lägg till Objekt**. Välj dess **Typ**, ge det ett **Namn** och eventuellt en **Beskrivning**. Namnet och typen utgör tillsammans objektets identitet, så två objekt av samma typ kan inte ha samma namn.

### Fyll i dess anpassade fält

Öppna det nya objektet. Dess källa står som **Tillagt av dig**, och dess sida **Anpassade fält** tar emot de värden ditt projekt följer.
:::

Tre typer kan du lägga till manuellt:

- `external.service` (**Extern tjänst**): ett API från tredje part eller ett beroende av en programvarutjänst.
- `external.database` (**Extern databas**): en databas som inte är en server OneUptime kan modellera. En databasserver, egendriven eller hanterad, från PostgreSQL till Snowflake, hör i stället hemma under **Databaser → Skapa Databas** ([Databaser](/docs/telemetry/databases)): den posten kopplas till de traces, containrar och motormätvärden som nämner samma adress, vilket ett inventarieobjekt aldrig gör, och lägger du till samma server på båda sätten blir det två okopplade poster.
- `appliance` (**Appliance**): hårdvara eller programvara utan agent.

Begränsningen förhindrar dubbletter. Ett manuellt skapat objekt av en typ som OneUptime kan observera, som en värd, skulle få nyckel efter namnet du skrev, medan det upptäckta objektet för samma maskin får nyckel efter de attribut den rapporterar. De två skulle aldrig gå ihop, så samma värd skulle stå två gånger i din lista för alltid.

## Arkivera i stället för att radera

Arkivering tar ett objekt ur listan medan det behåller sin identitet, sin historik och sina värden i anpassade fält. Det säger: Det här har jag sett, och jag vill inte ha det i min lista. Ett arkiverat objekt fortsätter att samla in telemetri.

| Källa | Arkivera | Radera |
| --- | --- | --- |
| **Upptäckt** | Förblir arkiverat. | Kommer tillbaka med nästa batch av dess telemetri. |
| **Speglat** | Förblir arkiverat. | Kommer tillbaka med nästa kopia. Radera den ursprungliga posten i stället. |
| **Tillagt av dig** | Förblir arkiverat. | Borta för gott. |

För att arkivera objekt markerar du dem i **Alla objekt** och arkiverar dem på en gång, eller öppnar ett objekt och använder kortet **Arkivera** på dess sida **Inställningar**. Arkiverade objekt finns under **Inventarie → Avancerad → Arkiverad**, där du kan markera dem och återställa dem.

> [!NOTE]
> OneUptime raderar aldrig ett objekt som innehåller något du har skrivit: värden i anpassade fält, en beskrivning eller en relation som du har lagt till via API:et. Det är den enda kopian och det finns ingen ångra, så när objektets post raderas eller dess telemetri upphör arkiveras objektet i stället. Du hittar det under **Avancerad → Arkiverad** med allt du skrev kvar, tills du raderar det.

## Relationer och topologi

OneUptime kopplar ihop objekt med riktade relationer när det observerar dem. **Inventarie → Topologi** ritar dem, och ett objekts sida **Anslutningar** listar dess egna. Se [Topologi](/docs/telemetry/topology).

| Relation | Till exempel |
| --- | --- |
| `runs-on` | En pod körs på en nod; en virtuell maskin körs på sin värd. |
| `member-of` | En pod, nod eller namnrymd är medlem i ett kluster. |
| `hosted-on` | En tjänst körs på en värd. |
| `part-of` | En pod är en del av sin deployment. |
| `depends-on` | En tjänst anropar en annan, utifrån de spans som går mellan dem. |

## Nästa steg

:::cards
- [Anpassade inventariefält](/docs/inventory/custom-fields): Följ serienummer, garantidatum, ägare och livscykelstatus.
- [Exportera till en CMDB](/docs/inventory/cmdb-sync): Hämta katalogen in i ditt eget styrande system.
- [Databaser](/docs/telemetry/databases): Övervaka de databasservrar dina tjänster använder.
:::
