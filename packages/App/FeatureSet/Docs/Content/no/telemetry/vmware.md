# VMware-agent

OneUptimes VMware-agent overvåker VMware vSphere: vCenter Server, ESXi-verter, virtuelle maskiner, datastores, klynger, ressurspooler og vSAN. Den er en vanlig OpenTelemetry Collector der [`vcenter`-mottakeren](https://github.com/open-telemetry/opentelemetry-collector-contrib/tree/main/receiver/vcenterreceiver) leser vSphere-API-et med en skrivebeskyttet bruker, stempler hver måling med navnet på vCenter-et ditt og sender den til OneUptime: ingen plugin på vCenter og ingenting inne i VM-ene. [VMware-monitorer](/docs/monitor/vmware-monitor) varsler ut fra det som kommer inn.

:::cards
- [Installer agenten](#installer-agenten): En skrivebeskyttet bruker, deretter installasjonsskriptet, Docker Compose eller systemd.
- [Hva agenten samler inn](#hva-agenten-samler-inn): Hvert vSphere-objekt, identiteten og målingene.
- [AI-agent](#ai-agent): La OneUptime AI lese vCenter mens den undersøker.
- [Feilsøking](#feilsøking): Et diagnoseskript, og de vanlige problemene.
:::

## Slik fungerer det

Én agent overvåker ett vSphere-endepunkt: en **vCenter Server**, som dekker hvert datasenter, hver klynge og hver vert den administrerer, eller en **frittstående ESXi-vert** som ingen vCenter administrerer. Kjør én agent per vCenter. Collectoren går gjennom hele inventaret én gang per innsamling (hvert 2. minutt som standard) og sender én ressurs per objekt. Den samme Compose-filen kjører VMware-AI-agenten ved siden av, for OneUptime AI. Vil du helst slippe Docker? Den samme collectoren, med samme konfigurasjon, kjører også som systemd-tjeneste på hvilken som helst Linux-maskin.

```mermaid title="Fra vSphere til OneUptime"
flowchart TB
    vsphere["vCenter Server<br/>eller en ESXi-vert"]
    collector["Collector,<br/>vcenter-mottaker"] -->|"leser inventaret<br/>hvert 2. minutt"| vsphere
    collector -->|"OTLP"| oneuptime["OneUptime"]
    oneuptime -->|"undersøker en hendelse<br/>eller et varsel"| ai["VMware-AI-agent"]
    ai -->|"skrivebeskyttede<br/>govc-kommandoer"| vsphere
```

vCenter-et registrerer seg med de første dataene sine, under navnet agenten stempler på hver måling som `vmware.vcenter.name`. For å overvåke et vCenter uten å kjøre agenten i det hele tatt, se [VMware uten agent](/docs/telemetry/vmware-agentless): En av sondene dine samler inn de samme dataene med en skrivebeskyttet konto.

## Før du begynner

- Docker Engine 20.10 eller nyere med Docker Compose v2-pluginen, eller, for å installere uten Docker, en Linux-maskin (x86_64 eller arm64) med systemd 235 eller nyere. Uansett må maskinen nå vCenter over HTTPS (TCP 443).
- vCenter Server eller ESXi 7.0 eller nyere: Mottakeren støtter vSphere 7 og 8.
- En konto som kan opprette en vSphere-bruker og gi den en rolle på det øverste vCenter-objektet.
- En inntaksnøkkel. Opprett en under **Prosjektinnstillinger → Telemetri og APM → Inntaksnøkler** og kopier verdien.

### Hvor du kjører agenten

Agenten snakker med vCenter over HTTPS, så den trenger ikke å kjøre i nærheten, og ideelt sett bør den verken kjøre på vCenter Server Appliance eller i en VM på klyngen den overvåker: Hvis den klyngen går ned, går overvåkingen din ned med den. En liten administrasjons-VM på separat maskinvare, en overvåkingsvert eller en hvilken som helst maskin som kjører Docker (eller, uten Docker, en hvilken som helst Linux-maskin med systemd) og når vCenter på TCP 443, er riktig sted. Den valgfrie syslog-lytteren krever også at ESXi-vertene når agenten på syslog-porten (se [Send ESXi-syslog](#valgfritt-send-esxi-syslog)).

## Installer agenten

:::steps
### Opprett den skrivebeskyttede vSphere-brukeren

Agenten leser bare: inventaret, ytelsestellere og vSAN-statistikk. Gi den en egen konto med den innebygde rollen **Read-Only**, aldri en administrator.

:::tabs
@tab vSphere Client
1. Opprett kontoen: Åpne _Menu → Administration → Single Sign On → Users and Groups_, velg domenet `vsphere.local` (eller identitetskilden din), klikk **Add**, gi brukeren navnet `oneuptime` og angi et passord. Brukeren er da `oneuptime@vsphere.local`.
2. Tildel rollen: Velg det øverste objektet **vCenter Server** i inventaret _Hosts and Clusters_, åpne fanen **Permissions**, klikk **Add**, velg brukeren, sett rollen til **Read-Only** og huk av for **Propagate to children**.
@tab govc
Fra en maskin med administratorlegitimasjon:

```bash
govc sso.user.create -p 'a-strong-password' -R ReadOnly oneuptime
govc permissions.set -principal oneuptime@vsphere.local -role ReadOnly -propagate=true /
```
@tab PowerCLI
Fra en økt som er koblet til vCenter som administrator:

```powershell
New-SsoPersonUser -UserName oneuptime -Password 'a-strong-password'
New-VIPermission -Entity (Get-Folder -NoRecursion) -Principal 'VSPHERE.LOCAL\oneuptime' -Role ReadOnly -Propagate:$true
```
@tab ESXi Host Client
For en frittstående ESXi-vert (uten vCenter) oppretter du brukeren under _Host → Manage → Security & Users → Users_ og gir den rollen Read-Only under _Host → Manage → Security & Users → Permissions_. Eller kjør `esxcli system account add` i vertens skall, og deretter `esxcli system permission set --id oneuptime --role ReadOnly`.
:::

> [!IMPORTANT]
> Propagering er delen folk overser. Mottakeren går gjennom datasentre, klynger, verter, VM-er, datastores og ressurspooler, og hvert objekt brukeren ikke kan se, utelates i det stille. En Read-Only-rolle tildelt på vCenter-objektet _uten_ propagering gir et inventar uten innhold og et dashbord fullt av nuller.

### Installer og start agenten

Hver OneUptime leverer agentens installasjonsskript og filer fra sin egen utgivelse: Kommandoene nedenfor laster dem ned fra `https://oneuptime.com`, så på en selvdriftet OneUptime erstatter du den adressen med URL-en din. Installasjonsskriptet lagres først som `install.sh`, slik at du kan lese det før du kjører det.

:::tabs
@tab install.sh
Last ned installasjonsskriptet og kjør det på maskinen som skal være vert for agenten:

```bash
curl -fsSL https://oneuptime.com/install/vmware-agent -o install.sh
bash install.sh
```

Skriptet spør etter OneUptime-URL-en din, inntaksnøkkelen, et navn på vCenter-et, vCenter-endepunktet og den skrivebeskyttede legitimasjonen (det leser passordet uten ekko), og om AI-agenten kan bruke rettinger (i så fall etter en egen vSphere-bruker for den og VM-ene den aldri må endre). Det installerer til `/opt/oneuptime-vmware-agent`, skriver en fil med `0600` kalt `.env` og starter agenten med Docker Compose. Det setter hver verdi i anførselstegn for Docker Compose slik du skrev den, så et passord med `$`, `#`, mellomrom eller anførselstegn fungerer slik du skrev det. Å kjøre skriptet igjen gjenbruker alt i en eksisterende `.env`-fil i stedet for å spørre på nytt, og det er slik du [oppgraderer agenten](#oppgradere-agenten).
@tab Docker Compose
Last ned `docker-compose.yml` og `otel-collector-config.yaml` fra din OneUptime til en ny mappe:

```bash
mkdir oneuptime-vmware-agent && cd oneuptime-vmware-agent
curl -fsSLO https://oneuptime.com/install/vmware-agent/docker-compose.yml
curl -fsSLO https://oneuptime.com/install/vmware-agent/otel-collector-config.yaml
```

Opprett en `.env`-fil ved siden av dem. Den inneholder et passord, så hold den privat med `chmod 600 .env`:

```bash title=".env"
ONEUPTIME_URL=YOUR_ONEUPTIME_URL
ONEUPTIME_INGESTION_KEY=YOUR_TELEMETRY_INGESTION_TOKEN
VMWARE_VCENTER_NAME=my-vcenter
VCENTER_ENDPOINT=https://vcsa.example.com
VCENTER_USERNAME=oneuptime@vsphere.local
VCENTER_PASSWORD=a-strong-password
VCENTER_INSECURE_SKIP_VERIFY=true
VCENTER_COLLECTION_INTERVAL=2m
VMWARE_AGENT_CONTAINER_NAME=oneuptime-vmware-agent
VMWARE_AI_AGENT_CONTAINER_NAME=oneuptime-vmware-ai-agent
```

Et passord med `$`, `#`, mellomrom eller anførselstegn skal i enkle anførselstegn (se [vCenter avviser påloggingen](#feilsøking)). Start agenten:

```bash
docker compose up -d
```
@tab systemd
Agenten trenger ikke Docker: Den er én OpenTelemetry Collector-binærfil og én konfigurasjonsfil. På en Linux-maskin (x86_64 eller arm64) med systemd 235 eller nyere (Ubuntu 18.04, Debian 10, RHEL 8 eller nyere) kjører du utgivelsen av `otelcol-contrib` som agenten fester, med den samme `otel-collector-config.yaml`, som en systemd-tjeneste. Enheten agenten leverer for dette, [`oneuptime-vmware-agent-native.service`](https://oneuptime.com/install/vmware-agent/systemd/oneuptime-vmware-agent-native.service), kjører collectoren som en midlertidig, upriviligert bruker uten capabilities og uten noe den kan skrive til.

Last ned collectoren, konfigurasjonen og enheten, og installer dem til `/opt/oneuptime-vmware-agent`:

```bash
cd "$(mktemp -d)"
VERSION=0.167.0   # the collector release the agent pins
ARCH=$(uname -m | sed 's/x86_64/amd64/;s/aarch64/arm64/')
curl -fL -o otelcol-contrib.tar.gz \
  https://github.com/open-telemetry/opentelemetry-collector-releases/releases/download/v${VERSION}/otelcol-contrib_${VERSION}_linux_${ARCH}.tar.gz
curl -fsSLO https://oneuptime.com/install/vmware-agent/otel-collector-config.yaml
curl -fsSL -o oneuptime-vmware-agent.service \
  https://oneuptime.com/install/vmware-agent/systemd/oneuptime-vmware-agent-native.service

sudo install -d -m 0755 /opt/oneuptime-vmware-agent
sudo tar --no-same-owner --preserve-permissions -xzf otelcol-contrib.tar.gz -C /opt/oneuptime-vmware-agent otelcol-contrib
sudo install -m 0644 otel-collector-config.yaml /opt/oneuptime-vmware-agent/otel-collector-config.yaml
sudo install -m 0644 oneuptime-vmware-agent.service /etc/systemd/system/oneuptime-vmware-agent.service
```

Innstillingene skal i `/opt/oneuptime-vmware-agent/.env`: de samme variablene som i `.env`-filen til Docker-installasjonen. Den inneholder et passord, så gjør den lesbar bare for root før du åpner den:

```bash
sudo touch /opt/oneuptime-vmware-agent/.env
sudo chmod 600 /opt/oneuptime-vmware-agent/.env
sudoedit /opt/oneuptime-vmware-agent/.env
```

Legg inn dette:

```bash
ONEUPTIME_URL=YOUR_ONEUPTIME_URL
ONEUPTIME_INGESTION_KEY=YOUR_TELEMETRY_INGESTION_TOKEN
VMWARE_VCENTER_NAME=my-vcenter
VCENTER_ENDPOINT=https://vcsa.example.com
VCENTER_USERNAME="oneuptime@vsphere.local"
VCENTER_PASSWORD="a-strong-password"
VCENTER_INSECURE_SKIP_VERIFY=true
VCENTER_COLLECTION_INTERVAL=2m
```

systemd leser denne filen, ikke et skall: Hold brukernavnet og passordet i doble anførselstegn, der hver `\` skrives `\\` og hver `"` skrives `\"` — `DOMAIN\user` er `"DOMAIN\\user"` —, mens `$`, `#`, `'` og mellomrom går inn som de er. Det er formen alle systemd-versjoner leser likt; eldre versjoner (RHEL 8 sin, for eksempel) dropper en omvendt skråstrek selv innenfor enkle anførselstegn. Start deretter agenten, og la den starte ved hver oppstart:

```bash
sudo systemctl daemon-reload
sudo systemctl enable oneuptime-vmware-agent
sudo systemctl restart oneuptime-vmware-agent
```

Denne installasjonen kjører bare collectoren: [AI-agenten](#ai-agent) leveres bare som containerimage. Kjør én agent per vCenter: Hvis du går bort fra Docker-installasjonen, kjør `docker compose down` der først, ellers kommer hver måling inn to ganger.
:::

### Bekreft installasjonen

Sjekk at agenten kjører, og les collectorens logger:

```bash
docker compose ps
docker logs -f oneuptime-vmware-agent
```

Installert med systemd? Sjekk tjenesten og journalen dens i stedet:

```bash
systemctl status oneuptime-vmware-agent --no-pager
sudo journalctl -u oneuptime-vmware-agent -f
```

Collectorens logger skal vise denne linjen når den har startet:

```text
Everything is ready. Begin running and processing data.
```

### Finn vCenter-et i OneUptime

Ingenting sendes før den første fullstendige gjennomgangen av inventaret er ferdig, så gi det ett innsamlingsintervall (2 minutter som standard). Åpne deretter **Produkter → Infrastruktur → VMware → Alle vCenter**: vCenter-et er der, med datasentrene, klyngene, ESXi-vertene, de virtuelle maskinene, datastorene og ressurspoolene sine. Siden **Topologi** tegner alt på ett kart og markerer det som krever oppmerksomhet: se [Topologi](/docs/telemetry/topology#åpne-en-ressurs-sitt-eget-kart). I **Inventar** er hver VM, ESXi-vert, klynge og datastore et element med navnet vCenter gir det, med hvor det befinner seg under navnet: for en VM verten og klyngen, for en vert klyngen og datasenteret.
:::

## Miljøvariabler

Docker Compose leser disse fra `.env` ved siden av `docker-compose.yml`; systemd-installasjonen leser dem fra `/opt/oneuptime-vmware-agent/.env`, og enheten dens gir de samme standardverdiene.

| Variabel | Påkrevd | Beskrivelse |
| --- | --- | --- |
| `ONEUPTIME_URL` | Ja | OneUptime-URL-en din, for eksempel `https://oneuptime.com` eller den selvhostede instansen din. Bruk `http://` og porten hvis instansen bare bruker HTTP. |
| `ONEUPTIME_INGESTION_KEY` | Ja | Inntaksnøkkelen fra **Prosjektinnstillinger → Telemetri og APM → Inntaksnøkler**. |
| `VMWARE_VCENTER_NAME` | Nei | vCenter-ets navn i OneUptime, stemplet på hver måling som ressursattributtet `vmware.vcenter.name`. Hold det stabilt: å endre det senere registrerer et nytt vCenter. Standard er `vmware-vcenter`. |
| `VCENTER_ENDPOINT` | Ja | Skjemaet og verten til vCenter Server eller en frittstående ESXi-vert, **uten** `/sdk`, for eksempel `https://vcsa.example.com`. |
| `VCENTER_USERNAME` | Ja | vSphere-brukeren med rollen Read-Only, for eksempel `oneuptime@vsphere.local` (eller `DOMAIN\user` for en Active Directory-identitetskilde). |
| `VCENTER_PASSWORD` | Ja | Passordet til den brukeren. Hvis det inneholder `$`, `#`, mellomrom eller anførselstegn, setter du det i enkle anførselstegn i `.env`-filen til Docker-installasjonen (`install.sh` gjør dette for deg), og i doble i den til systemd-installasjonen (se [Feilsøking](#feilsøking)). |
| `VCENTER_INSECURE_SKIP_VERIFY` | Nei | `true` godtar vCenters selvsignerte standardsertifikat (VMCA); `false` holder TLS-verifiseringen på. Standard er `false`. |
| `VCENTER_COLLECTION_INTERVAL` | Nei | Hvor ofte hele inventaret leses. Øk det til `5m` eller `10m` for svært store vCenter. Standard er `2m`. |
| `VMWARE_AGENT_CONTAINER_NAME` | Nei | Containernavnet til collectoren. Standard er `oneuptime-vmware-agent`. Agenten for et andre vCenter på samme maskin trenger sine egne navn: se [Overvåke flere vCenter](#overvåke-flere-vcenter). Installasjonsskriptet navngir containerne til en ny agent etter mappen dens med mindre du angir dem, og beholder dem når du kjører skriptet igjen. |
| `VMWARE_AI_AGENT_CONTAINER_NAME` | Nei | Containernavnet til AI-agenten. Standard er `oneuptime-vmware-ai-agent`, og for en andre agent et navn ved siden av collectorens, for eksempel `oneuptime-vmware-ai-agent-vcenter2`. |

AI-agentens egne innstillinger står under [AI-agent](#ai-agent).

## Hva agenten samler inn

Ved hvert `VCENTER_COLLECTION_INTERVAL` går mottakeren gjennom hele vSphere-inventaret og sender én OpenTelemetry-ressurs per objekt. Identiteten til hvert objekt ligger i **ressursattributtene** — `vcenter.datacenter.name`, `vcenter.cluster.name`, `vcenter.host.name`, `vcenter.vm.name` / `vcenter.vm.id`, `vcenter.datastore.name`, `vcenter.resource_pool.name` / `vcenter.resource_pool.inventory_path` — og agenten legger `vmware.vcenter.name` på toppen, så OneUptime arkiverer alt under vCenter-et ditt:

| vSphere-objekt | Identitet (ressursattributter) | Målinger |
| --- | --- | --- |
| Datasenter | `vcenter.datacenter.name` | `vcenter.datacenter.cluster.count`, `vcenter.datacenter.host.count`, `vcenter.datacenter.vm.count`, `vcenter.datacenter.datastore.count`, `vcenter.datacenter.disk.space`, `vcenter.datacenter.cpu.limit`, `vcenter.datacenter.memory.limit` |
| Klynge | + `vcenter.cluster.name` | `vcenter.cluster.cpu.effective`, `vcenter.cluster.cpu.limit`, `vcenter.cluster.memory.effective`, `vcenter.cluster.memory.limit`, `vcenter.cluster.host.count`, `vcenter.cluster.vm.count`, `vcenter.cluster.vm_template.count`, `vcenter.cluster.vsan.*` (gjennomstrømning, operasjoner, latens, overbelastninger) |
| ESXi-vert | + `vcenter.host.name` (og `vcenter.cluster.name` når verten er i en klynge) | `vcenter.host.cpu.usage` / `.capacity` / `.utilization` / `.reserved`, `vcenter.host.memory.usage` / `.utilization` / `.capacity`, `vcenter.host.disk.latency.avg` / `.latency.max` / `.throughput`, `vcenter.host.network.usage` / `.throughput` / `.packet.rate` / `.packet.drop.rate` / `.packet.error.rate`, `vcenter.host.vsan.*`, `vcenter.host.alarm.count` |
| Virtuell maskin | + `vcenter.host.name`, `vcenter.vm.name`, `vcenter.vm.id` (instans-UUID); `vcenter.resource_pool.*` eller `vcenter.virtual_app.*` | `vcenter.vm.disk.usage`, `vcenter.vm.disk.utilization`, `vcenter.vm.memory.usage` / `.utilization` / `.ballooned` / `.swapped` / `.swapped_ssd`; bare påslåtte VM-er: `vcenter.vm.cpu.usage`, `vcenter.vm.cpu.readiness`, `vcenter.vm.cpu.utilization`, `vcenter.vm.disk.latency.avg` / `.latency.max` / `.throughput`, `vcenter.vm.network.*`, `vcenter.vm.vsan.*` |
| VM-mal | `vcenter.vm_template.name`, `vcenter.vm_template.id` | bare `vcenter.vm.disk.usage` |
| Datastore | + `vcenter.datastore.name` | `vcenter.datastore.disk.usage`, `vcenter.datastore.disk.utilization`, `vcenter.datastore.alarm.count` |
| Ressurspool | + `vcenter.resource_pool.name`, `vcenter.resource_pool.inventory_path` | `vcenter.resource_pool.cpu.usage` / `.cpu.shares`, `vcenter.resource_pool.memory.usage` / `.memory.shares` / `.memory.ballooned` / `.memory.swapped` / `.memory.granted` |

Tellings- og kapasitetsmålinger fordeles over **datapunktattributter**, som er nøyaktig det du filtrerer og grupperer etter i monitorkriterier:

| Attributt | Verdier | Båret av |
| --- | --- | --- |
| `direction` | `read` / `write` for disk, `transmitted` / `received` for nettverk | Disklatens og -gjennomstrømning, nettverksgjennomstrømning og pakkerater |
| `disk_state` | `available` / `used` | `vcenter.datastore.disk.usage`, `vcenter.vm.disk.usage`, `vcenter.datacenter.disk.space` |
| `status` | `red` / `yellow` / `green` / `gray` (den samlede statusen til objektet i vSphere) | `vcenter.datacenter.cluster.count` / `.host.count` / `.vm.count` |
| `vcenter.alarm.state` | `red` / `yellow` | `vcenter.host.alarm.count`, `vcenter.datastore.alarm.count` |
| `power_state` | Verter: `on` / `off` / `standby` / `unknown`; VM-er: `on` / `off` / `suspended` / `unknown` | `vcenter.datacenter.host.count` / `.vm.count`, `vcenter.cluster.vm.count` |
| `effective` | `true` / `false` (lagret som strenger) | `vcenter.cluster.host.count` |
| `object` | NIC-, disk- eller vCPU-instansen (for eksempel `vmnic0`) | Disk- og nettverksserier per enhet for verter og VM-er |
| `cpu_reservation_type` | `total` / `used` | `vcenter.host.cpu.reserved` |
| `type` | Minne: `guest` / `host` / `overhead`, `private` / `shared`; vSAN: `read` / `write` / `unmap` | Minneserier for ressurspooler, vSAN-latens og -operasjoner |

Enhetene er mottakerens egne OTLP-enheter, som OneUptime skalerer for visning: `MHz` for CPU-bruk og -kapasitet, `%` for utnyttelse og CPU ready, `MiBy` for minne i verter, VM-er og ressurspooler, `By` for minne i klynger og datasentre og all diskplass, `ms` for disklatens i verter og VM-er, og `us` (mikrosekunder) for vSAN-latens. I monitorkriterier får identitetsattributtene prefikset `resource.` (`resource.vcenter.host.name`, `resource.vmware.vcenter.name`), mens datapunktattributter står uten prefiks (`disk_state`, `power_state`, `status`).

OneUptime skriver også swapratene som hver VM og ressurspool vurderes etter, `oneuptime.vmware.vm.memory.swap_out.rate` / `.swap_in.rate` og `oneuptime.vmware.resource_pool.memory.swap_out.rate` / `.swap_in.rate`, ut fra det mottakeren sender: se [Swappet minne betyr ikke at det swappes](#swappet-minne-betyr-ikke-at-det-swappes).

`vcenter.host.memory.capacity`, `vcenter.host.alarm.count` og `vcenter.datastore.alarm.count` er av som standard upstream; den medfølgende konfigurasjonen slår dem på. OneUptime deler på den første for minneutnyttelsen til verter, og de to andre sier hvilke verter og datastores som har en alarm i vCenter: De kom med versjon 0.167.2 av agenten, og en eldre forteller bare OneUptime hvor mange verter i et datasenter som har et problem. En kommentar i `otel-collector-config.yaml` lister opp de andre valgfrie målingene (`vcenter.vm.cpu.time`, `vcenter.vm.memory.granted`, `vcenter.host.memory.active`, `vcenter.host.memory.ballooned`, `vcenter.host.memory.granted`, `vcenter.vm.network.broadcast.packet.rate`, `vcenter.vm.network.multicast.packet.rate`): Slå på hvilken som helst av dem på samme måte.

### Strømtilstanden til VM-er

Mottakeren sender ingen måling for strømtilstanden til en VM. Den sender `vcenter.vm.cpu.*` **bare for påslåtte VM-er**, så OneUptime utleder tilstanden fra det som kom inn i hver innsamling: En VM som rapporterte CPU-målinger, er **Powered on**; en som bare rapporterte minne- og diskbruk, er **Slått av** (eller suspendert: vSphere skiller ikke mellom de to her). VM-maler har ingen strømtilstand. Dette leser **en hel innsamling om gangen**, og derfor har eksportørens medfølgende `sending_queue.batch` en stor `min_size` og med vilje `max_size: 0` (ingen øvre grense): En innsamling fordelt over to eksporter ville nullstille inventartellingene og "slå av" VM-er. Behold batch-innstillingene slik de leveres.

## vCenter-et i OneUptime

![vCenter-oversikten med antall datasentre, klynger, ESXi-verter, virtuelle maskiner og datastores, sammen med vertenes CPU og minne, datastorebruk og VM-CPU ready](/docs/static/images/VMwareVCenterOverview.png)

Siden **Oversikt** svarer først på "er dette vCenter-et friskt". Topptekstet viser om data kommer fram og hvordan det står til med vCenter-et: **Feilfri**, **Redusert** mens noe trenger en titt, **Ikke feilfri** mens noe trenger noen nå, eller **Tilstand ukjent** mens vCenter-et er frakoblet, siden den siste rapporten da ikke lenger er sannheten. Brikkene teller datasentrene, klyngene, ESXi-vertene vCenter når av alle, de påslåtte VM-ene av alle, malene og datastorene, og alle unntatt datasentrene åpner listen sin.

Deretter kommer **Krever oppmerksomhet**: alt som trenger noen, det mest presserende først, hver med årsaken og ett steg fra siden sin. En ESXi-vert som vCenter ikke når, en datastore som er mer enn 90 % full, og en VM der verten swapper ut minnet akkurat nå, er kritiske. En vert som er mer enn 90 % opptatt, en datastore som er mer enn 80 % full, en VM som venter på en ledig CPU, der verten tar tilbake minne, eller som leser swappet minne tilbake eller beholder mer enn 1 GiB av det, og en klynge med verter som ikke er effektive eller uten minnet til å miste én av dem, trenger en titt. Det vCenter selv rapporterer om et objekt, står der også: se [Problemer som vCenter rapporterer](#problemer-som-vcenter-rapporterer). Hver terskel er en som prosjektet ditt kan endre eller slå av: se [Helseregler](#helseregler). Når ingenting krever oppmerksomhet, vises ikke noe kort.

Under det står de effektive vertene, vertenes CPU og minne vektet etter kapasitet, den fulleste datastoren og den verste CPU ready-tiden for en VM, med diagrammene sine; **ESXi-verter**, status og last for hver vert ett steg fra siden dens; og de største forbrukerne.

### Hva en verts status sier

vCenter rapporterer en verts CPU- og minnebruk bare mens verten er tilkoblet og kjører, og en ESXi-vert som kjører, bruker alltid minne. En vert som ikke rapporterer noen bruk i det hele tatt, er derfor nede, og det datasenteret teller (verter vCenter har mistet kontakten med, avslåtte verter og verter i standby), sier på hvilken måte:

| Status | Når |
| --- | --- |
| **Tilkoblet** | vCenter når den, og den rapporterer hva den bruker. Den trenger en titt mens CPU-en eller minnet er mer enn 90 % opptatt, eller vCenter rapporterer et problem på den. |
| **Svarer ikke** | vCenter har mistet kontakten med den: den krasjet, mistet strømmen eller administrasjonsnettverket, eller ble koblet fra. Kritisk: VM-ene på den viser **Frakoblet** og er nede, med mindre vSphere HA har startet dem på nytt et annet sted. |
| **Slått av** | Noen slo den av via vCenter. Ikke et problem i seg selv. |
| **I standby** | vSphere DPM satte den i standby for å spare strøm, og vekker den når klyngen trenger den. Ikke et problem i seg selv. |
| **Slått av eller i standby** | Den rapporterer ingen bruk, og datasenteret har verter som er slått av, og andre i standby. |
| **Ingen bruk rapportert** | Den rapporterer ingen bruk, og det datasenteret teller, sier ikke hvorfor. Den trenger en titt. |
| **Rapporterer ikke** | vCenter har ikke rapportert den på mer enn 15 minutter. |

### Problemer som vCenter rapporterer

vCenter utløser alarmer på verter, VM-er, klynger og datastores, og viser konfigurasjonsproblemer, for eksempel SSH som er latt stå på, eller en klynge som ikke kan utføre failover. **Krever oppmerksomhet** nevner objektet og problemet, listen sier det under statusen til objektet med de berørte først, og siden til objektet viser alle under **Problemer i vCenter**. Hvor mye det er å si, avhenger av hva som samler inn vCenteret:

| Samlet inn av | Hva OneUptime sier |
| --- | --- |
| En sonde, fra versjon 19.1.0 | Hvert problem ved navn, om det er en alarm eller et konfigurasjonsproblem, kritisk eller en advarsel, siden når, og om noen har bekreftet det i vCenter |
| VMware-agenten, fra versjon 0.167.2 | Hvor mange kritiske alarmer og advarselsalarmer hver vert og hver datastore har; for VM-er og klynger bare hvor mange i et datasenter som har et kritisk problem |
| En eldre agent eller sonde | Hvor mange verter, VM-er og klynger i et datasenter som har et problem |

Der OneUptime ikke vet hvilke, sier listen og siden til objektet hvordan du finner det ut: Oppgrader agenten, [la en sonde samle inn vCenteret](/docs/telemetry/vmware-agentless), eller se under _Monitor → Issues and Alarms_ i vSphere Client. Rollen Read-Only er nok til alt dette.

Det OneUptime allerede sier, blir ikke sagt to ganger: Alarmene til en vert som vCenter ikke når, CPU- og minnealarmene til en travel vert og bruksalarmen til en full datastore står bare under **Problemer i vCenter**, og det samme gjør advarslene til en VM. OneUptime leser bare alarmer: Bekreft eller tilbakestill dem i vCenter.

### Swappet minne betyr ikke at det swappes

`vcenter.vm.memory.swapped` er hvor mye av minnet til en VM som ligger i swapfilen til verten. ESXi lar en swappet side ligge der til VM-en bruker den igjen, så en VM kan beholde noen få MiB swappet i ukevis etter at minnepresset som la dem der, er borte. Minne som er igjen fra tidligere, er ikke et problem i seg selv: at verten swapper ut minne akkurat nå, er det.

Der en sonde samler inn vCenter-et, leser den vSpheres egne swaprater, `mem.swapoutRate` og `mem.swapinRate`, i gjennomsnitt siden forrige innsamling: de fanger også opp minne som er swappet ut og lest tilbake mellom to rapporter. Agentens `vcenter`-mottaker sender ingen swaprate, så for et vCenter som agenten samler inn, regner OneUptime ut raten fra hvordan det swappede minnet til en VM endrer seg mellom to rapporter. Siden til en VM viser under **Swapping nå** hvilken vei minnet går, og hvor raten kom fra: **Målt av vSphere** eller **Regnet ut fra de to siste rapportene**. Med standardreglene:

| Swappet minne for en VM | Det Krever oppmerksomhet sier |
| --- | --- |
| Verten swapper det ut akkurat nå | Kritisk |
| VM-en leser swappet minne tilbake raskere enn 1 MiB/s | Trenger en titt |
| Holder seg likt, mer enn 1 GiB | Trenger en titt, som swappet tidligere |
| Holder seg likt, 1 GiB eller mindre | Ingenting |

En utregnet rate trenger to rapporter med mindre enn 15 minutters mellomrom, så den første rapporten for en VM, eller en etter et opphold, sier bare hvor mye som er swappet. En ressurspool trenger bare en titt mens minnet dens swappes ut; vSphere har ingen egen swaprate for en pool, så raten dens regnes alltid ut.

Raten som VM-er og pooler vurderes etter, skriver OneUptime som egne målinger, `oneuptime.vmware.vm.memory.swap_out.rate` og `oneuptime.vmware.resource_pool.memory.swap_out.rate` (og `swap_in`-motstykkene deres), uansett om en sonde eller agenten samler inn vCenter-et. [Varslingsmalene](/docs/monitor/vmware-monitor#ferdige-varslingsmaler) **VM Memory Swapping** og **Resource Pool Memory Swapping** leser dem.

### Helseregler

Hver terskel ovenfor er en regel prosjektet ditt kan endre: Åpne **Produkter → Infrastruktur → VMware**, deretter **Innstillinger → Helseregler**. Reglene gjelder for hvert vCenter i prosjektet, med mindre det har [egne regler](#regler-for-ett-vcenter-én-klynge-én-vert-eller-én-vm): **Krever oppmerksomhet**, siden til hvert objekt, Status-kolonnen og utnyttelseslinjene i listene, og Topologi. Flisene i Oversikt som tar gjennomsnittet over verter eller VM-er, har sine egne terskler. La en terskel stå tom for å slå av regelen dens. Det som ikke har noen terskel, vises alltid: en vert som vCenter ikke når, en klynge uten minnet til å miste en vert, og problemene vCenter rapporterer.

| Kort | Regel | Standard |
| --- | --- | --- |
| **Travle ESXi-verter** | CPU, minne | En advarsel over 90 % for hver |
| **Fulle datalagre** | Brukt plass | En advarsel over 80 %, kritisk over 90 % |
| **Swapping i VM-er** | Swapping ut nå | Kritisk over 0 KiB/s: all swapping ut |
| **Swapping i VM-er** | Leser swappet minne tilbake | En advarsel over 1024 KiB/s |
| **Swapping i VM-er** | Swappet tidligere, ingen swapping nå | En advarsel over 1024 MiB |
| **Ballooning og CPU Ready for VM-er** | Minne tatt tilbake ved ballooning, CPU ready | En advarsel over 0 MiB (all ballooning), over 10 % |
| **Swapping i ressurspooler** | Swapping ut nå | En advarsel over 0 KiB/s: all swapping ut |

Standardverdiene er tersklene [varslingsmalene](/docs/monitor/vmware-monitor#ferdige-varslingsmaler) utløses ved: VM Memory Swapping utløses mens verten swapper ut minnet til en VM, og VM Swapped Memory High ved mer enn 1 GiB igjen i swapfilen. Å endre en regel endrer hva sidene markerer, ikke monitorene dine, som beholder sine egne kriterier.

**Minimumsvarighet.** Hvert kort kan vente før det markerer et objekt: Åpne **Flere felt** på kortet og angi **Minimumsvarighet (minutter)**. Et objekt markeres da først når hver rapport i så lang tid har ligget over terskelen, så en vert som er travel i én rapport, ikke flagges som en som har vært travel hele tiden. 0, standardverdien, vurderer bare siste rapport; den lengste ventetiden er 30 minutter. **Krever oppmerksomhet** viser når en regel som ventet, begynte å gjelde.

#### Regler for ett vCenter, én klynge, én vert eller én VM

Under **Overstyringer**, nederst på samme side, gir **Legg til overstyring** ett vCenter, én klynge, én ESXi-vert eller én VM egne regler: et lab-vCenter som aldri skal tilkalle noen, eller en klynge av batchverter som er ment å kjøre med høy belastning. Velg hvor de gjelder, og deretter reglene de endrer; hver regel viser hva den erstatter. Regler som en overstyring ikke inneholder, forblir som de er.

Regel for regel har den mest spesifikke overstyringen forrang: overstyringen til en VM går foran den til verten, den til en vert foran den til klyngen, den til en klynge foran den til vCenter-et, og den til et vCenter foran prosjektets regler. Reglene til en klynge vurderer også vertene dens, VM-ene deres og ressurspoolene dens, og reglene til en vert vurderer VM-ene dens; et datalager følger reglene til vCenter-et sitt. Hver rad under **Overstyringer** viser hva den gjelder for, i hvilket vCenter, og hva den endrer. Slett en for å gi objektet tilbake til de bredere reglene.

### ESXi-verter

![Siden med verter som viser hver ESXi-vert med klynge, datasenter og CPU- og minneutnyttelse](/docs/static/images/VMwareHosts.png)

Listen **Verter** gir hver verts status, med årsaken til at den trenger en titt under, og CPU og minne, gule over 90 %. Velg en vert for å åpne siden dens. Den svarer på det siden til en vert utenfor VMware svarer på, med det vCenter vet om en hypervisor:

- **Oversikt**: **Krever oppmerksomhet** for verten og VM-ene den kjører; CPU, minne, latensen til den tregeste disken og nettverksgjennomstrømning i tidsrommet du velger, som fliser og diagrammer (dra over et diagram for å zoome inn); hendelsene og varslene som er åpne på verten; de mest belastede virtuelle maskinene, med dem som venter på en fysisk CPU markert; de fysiske nettverkskortene og lagringsenhetene, med pakkefeil og trege disker markert; hvilke vertsvarsler som er slått på; og detaljene om verten.
- **Virtuelle maskiner**: VM-ene og malene på verten, med status, ressurspool, CPU ready, CPU og minne.
- **Målinger**: vertens CPU-, minne-, nettverks- og diskserier som diagrammer, per nettverkskort og lagringsenhet, der hver kan åpnes i måleutforskeren.
- **Logger**: vertens egen syslog, så snart den sender den (se [Send ESXi-syslog](#valgfritt-send-esxi-syslog)). Inntil da gir fanen kommandoene som peker denne verten, eller hele klyngen dens, mot agenten. En vCenter som en sonde samler inn, har ingen syslog, fordi en sonde ikke mottar den.

Når vCenter slutter å rapportere en vert, sier siden det over fanene, med når vCenter sist rapporterte den. Etter 15 minutter uten rapport forlater verten inventaret: siden dens sier det da, og viser fortsatt de tidligere målingene.

De seks vertsvarslene (en vert som ikke svarer, CPU- og minnemetning, høy disklatens, nettverkspakkefeil og forkastede pakker) overvåker hver for seg alle vertene i vCenter og utløses for hver vert som går over dem. Kortet **Vertsvarsler** på en verts side viser hvilke som er slått på, og knappen åpner vCenters **Anbefalinger** med de manglende allerede valgt: Opprett dem der, én gang, for alle vertene.

### Virtuelle maskiner

![Siden med virtuelle maskiner som viser hver VM med vert, strømtilstand, klynge, ressurspool, CPU ready, CPU og minne](/docs/static/images/VMwareVirtualMachines.png)

Avslåtte virtuelle maskiner og maler vises også. vCenter rapporterer CPU-tellere bare for påslåtte VM-er, så CPU-kolonnene deres viser N/A i stedet for en villedende null.

Siden til en VM sier hva den gjør (**Kjører**, **Slått av**, **Mal**, eller **Frakoblet** mens vCenter ikke når verten dens) og hvor den kjører, med verten og klyngen ett steg unna. **Oversikt** har **Krever oppmerksomhet** for VM-en, CPU, CPU ready, minne og disk, hendelsene og varslene som er åpne på den, hvilke av de åtte VM-varslene som er slått på, og detaljene, med hvor mye av minnet som er swappet, og om verten flytter det akkurat nå (**Swapping nå**). **Målinger** har diagrammene.

### Datastores

![Siden med datastores som viser hver datastore med brukt og total kapasitet og en utnyttelseslinje](/docs/static/images/VMwareDatastores.png)

Siden til en datastore sier hvor full den er, rød over 90 % og gul over 80 %, hvor mye som er ledig og, mens den vokser, hvor mange dager som er igjen til den er full. Den viser hendelsene og varslene som er åpne på den, og hvilke av de to kapasitetsvarslene som er slått på.

### Klynger

Siden til en klynge sier om den er **Feilfri**, **Redusert** eller **Ikke feilfri**: hvor mange av vertene som er effektive, hvor mye av den effektive CPU-en og det effektive minnet vertene bruker, og om de andre vertene kunne tatt over VM-ene til den største verten (**Vertsfeil**). **Krever oppmerksomhet** for klyngen omfatter vertene og VM-ene deres, fanene **ESXi-verter** og **Virtuelle maskiner** viser dem, og **Klyngevarsler** viser hvilke av de tre varslene som er slått på.

En side der dataene ikke kan leses, sier det, med **Prøv igjen**, og en liste sier det i tabellen sin, med **Oppdater**.

## Valgfritt — Send ESXi-syslog

Som standard sender agenten bare målinger, så vCenter-ets side **Logger** forblir tom. ESXi-verter (og vCenter selv) kan videresende syslog til en hvilken som helst lytter, og den medfølgende `otel-collector-config.yaml` har et utkommentert mottakerpar `syslog` (TCP og UDP på port 5514, RFC 3164: ESXi sitt eget format), koblet til en utkommentert pipeline `logs` som stempler `vmware.vcenter.name`, så loggene havner på vCenter-et ditt.

:::steps
### Slå på mottakerne

Fjern kommentarene rundt de to mottakerne `syslog/*` og pipelinen `logs` i `otel-collector-config.yaml`.

### Åpne porten

Fjern kommentarene rundt blokken `ports:` i `docker-compose.yml`, så maskinen publiserer `5514/tcp` og `5514/udp`, og kjør deretter `docker compose up -d`. Med systemd er det ingen port å publisere, siden collectoren lytter på selve maskinen: Kjør `sudo systemctl restart oneuptime-vmware-agent` i stedet. Åpne porten i maskinens brannmur for ESXi-administrasjonsnettverket.

### Pek hver ESXi-vert mot agenten

Velg verten i vSphere Client, åpne _Configure → System → Advanced System Settings_, rediger `Syslog.global.logHost` og sett den til `udp://<agent-host>:5514` (eller `tcp://<agent-host>:5514`; skill flere mål med komma). Tillat deretter den utgående trafikken under _Configure → System → Firewall → Edit → syslog_. Eller, på hver vert, med `esxcli`:

```bash
esxcli system syslog config set --loghost='udp://<agent-host>:5514'
esxcli system syslog reload
esxcli network firewall ruleset set --ruleset-id=syslog --enabled=true
```

Med PowerCLI, for en hel klynge: `Get-VMHost | Get-AdvancedSetting -Name Syslog.global.logHost | Set-AdvancedSetting -Value 'udp://<agent-host>:5514' -Confirm:$false`.
:::

En syslog-mottaker lytter bare på én transport, og derfor er TCP og UDP to mottakere: La den ene stå utkommentert hvis du bare trenger den andre. TLS-syslog (`ssl://`) må termineres foran agenten; selve mottakeren snakker vanlig TCP og UDP. Collectorens standardimage leser syslog som det er: Det trengs ikke noe eget image.

## Merk vCenter-et med prosjektetiketter

Et ressursattributt som starter med `oneuptime.label.`, blir en prosjektetikett på vCenter-et: `oneuptime.label.<dimension>=<value>` er etiketten `<dimension>:<value>`. Legg til attributtene i prosessoren `resource` i `otel-collector-config.yaml`, ved siden av `vmware.vcenter.name`:

```yaml
processors:
  resource:
    attributes:
      # ...existing attributes...
      - key: oneuptime.label.team
        value: platform
        action: upsert
      - key: oneuptime.label.env
        value: production
        action: upsert
```

Collectoren leser konfigurasjonen bare når den starter: Kjør `docker compose restart oneuptime-vmware-agent`, eller `sudo systemctl restart oneuptime-vmware-agent` med systemd. vCenter-et viser deretter etikettene `team:platform` og `env:production`. Etiketter sammenlignes uten hensyn til store og små bokstaver, så en eksisterende etikett `Production` gjenbrukes i stedet for å dupliseres, og agenten fjerner aldri en etikett som noen har lagt til i OneUptime.

## Overvåke flere vCenter

Én agent leser ett vCenter. For å overvåke flere fra samme maskin installerer du hver i sin egen mappe, med sin egen `.env` og sine egne containernavn, for to containere kan ikke dele et navn:

```bash
INSTALL_DIR=/opt/oneuptime-vmware-agent-vcenter2 bash install.sh
```

Skriptet navngir containerne til agenten etter mappen: `oneuptime-vmware-agent-vcenter2` og `oneuptime-vmware-ai-agent-vcenter2`. For å velge dem selv setter du `VMWARE_AGENT_CONTAINER_NAME` og `VMWARE_AI_AGENT_CONTAINER_NAME` når du kjører det. Det lagrer navnene i `.env`-filen til den agenten, så når du kjører skriptet igjen for å oppgradere agenten, beholdes navnene, og en agent der du en gang redigerte `container_name` i `docker-compose.yml`, beholder det navnet. Gi hver mappe sitt eget navn: Docker Compose navngir et prosjekt etter mappen alene, så skriptet avviser en mappe med samme navn som en som allerede kjører en agent et annet sted. Med Docker Compose setter du i stedet navnene i `.env`-filen til hver agent.

Agentens systemd-enhet forutsetter `/opt/oneuptime-vmware-agent`: for en annen mappe lagrer du den under et annet navn, for eksempel `oneuptime-vmware-agent-vcenter2.service`, og endrer dens `WorkingDirectory`. Send mappen til diagnoseskriptet med `-d`.

Hvis den første agenten publiserer porten for [syslog](#valgfritt-send-esxi-syslog), publiserer du den andres på en annen, for eksempel `5515:5514`, og peker vertene til det vCenter-et mot den. Installasjonen uten Docker kjører ingen container: der er en andre agent en andre enhet, lagret under et annet navn, der `EnvironmentFile` og `ExecStart` angir dens egen mappe, og der collectoren rapporterer sine egne målinger på en annen port enn `8890`.

## Kjør som en systemd-tjeneste

Docker-installasjonen kan også kjøre under systemd, slik at den starter med maskinen og starter på nytt når den feiler. Enheten dens pakker inn Docker Compose og forutsetter at agenten ligger i `/opt/oneuptime-vmware-agent`, der installasjonsskriptet legger den:

```bash
sudo curl -fsSL https://oneuptime.com/install/vmware-agent/systemd/oneuptime-vmware-agent.service -o /etc/systemd/system/oneuptime-vmware-agent.service
sudo systemctl daemon-reload
sudo systemctl enable --now oneuptime-vmware-agent
```

Installasjonen uten Docker er allerede en systemd-tjeneste, med en egen enhet.

## Oppgradere agenten

Agenten rapporterer collector-versjonen som filene dens fester, som sin **Agentversjon**. Når den er eldre enn versjonen denne OneUptime-utgivelsen fester, vises et varseltegn ved siden av den på vCenter-ets side **Oversikt**. Velg det for å se disse kommandoene. En agent som ble installert før filene rapporterte en versjon, viser ingen før den er oppgradert på denne måten.

Collectoren er festet i `docker-compose.yml` (eller, uten Docker, av utgivelsen du lastet ned), og konfigurasjonen er en fil ved siden av, så å hente nye images alene flytter ikke agenten fremover:

:::tabs
@tab install.sh
Kjør `install.sh` igjen: Det gjenbruker hver verdi i den eksisterende `.env`-filen din (ingenting spørres om igjen), fornyer `docker-compose.yml` og `otel-collector-config.yaml` og oppretter agenten på nytt, slik at collectoren leser den nye konfigurasjonen. En agent som er installert utenfor `/opt/oneuptime-vmware-agent`, trenger mappen sin, `INSTALL_DIR=<folder> bash install.sh`, og beholder containernavnene sine.

```bash
curl -fsSL https://oneuptime.com/install/vmware-agent -o install.sh
bash install.sh
```
@tab Docker Compose
I agentens mappe, last ned begge filene på nytt (og gjør eventuelle endringer du hadde gjort i dem, på nytt), hent deretter imagene og opprett agenten på nytt:

```bash
curl -fsSLO https://oneuptime.com/install/vmware-agent/docker-compose.yml
curl -fsSLO https://oneuptime.com/install/vmware-agent/otel-collector-config.yaml
docker compose pull
docker compose up -d --force-recreate
```
@tab systemd
Kjør installasjonskommandoene igjen: De laster ned utgivelsen denne OneUptime fester, med den nyeste `otel-collector-config.yaml` og enheten, og lar `.env`-filen din være som den er (gjør eventuelle endringer i konfigurasjonen på nytt). Start deretter tjenesten på nytt:

```bash
cd "$(mktemp -d)"
VERSION=0.167.0   # the collector release the agent pins
ARCH=$(uname -m | sed 's/x86_64/amd64/;s/aarch64/arm64/')
curl -fL -o otelcol-contrib.tar.gz \
  https://github.com/open-telemetry/opentelemetry-collector-releases/releases/download/v${VERSION}/otelcol-contrib_${VERSION}_linux_${ARCH}.tar.gz
curl -fsSLO https://oneuptime.com/install/vmware-agent/otel-collector-config.yaml
curl -fsSL -o oneuptime-vmware-agent.service \
  https://oneuptime.com/install/vmware-agent/systemd/oneuptime-vmware-agent-native.service

sudo install -d -m 0755 /opt/oneuptime-vmware-agent
sudo tar --no-same-owner --preserve-permissions -xzf otelcol-contrib.tar.gz -C /opt/oneuptime-vmware-agent otelcol-contrib
sudo install -m 0644 otel-collector-config.yaml /opt/oneuptime-vmware-agent/otel-collector-config.yaml
sudo install -m 0644 oneuptime-vmware-agent.service /etc/systemd/system/oneuptime-vmware-agent.service
sudo systemctl daemon-reload
sudo systemctl restart oneuptime-vmware-agent
```
:::

## Avinstallere agenten

:::tabs
@tab Docker Compose
```bash
cd /opt/oneuptime-vmware-agent
docker compose down
```
@tab systemd
```bash
sudo systemctl disable --now oneuptime-vmware-agent
sudo rm /etc/systemd/system/oneuptime-vmware-agent.service
sudo systemctl daemon-reload
sudo rm -r /opt/oneuptime-vmware-agent
```
:::

Fjern deretter tillatelsen til brukeren `oneuptime` i vCenter hvis du ikke lenger trenger den, og AI-agentens egen bruker hvis du opprettet en.

## AI-agent

Agentens `docker-compose.yml` kjører også **VMware-AI-agenten**, `oneuptime-vmware-ai-agent` (image `oneuptime/resource-ai-agent:{{RESOURCE_AI_AGENT_IMAGE_TAG}}`). Mens OneUptime AI undersøker en hendelse eller et varsel på dette vCenter-et, kjører den skrivebeskyttede `govc`-kommandoer gjennom den — `govc vm.info web-01`, `govc events -n 50 /DC/vm/web-01`, `govc metric.sample -n 12 /DC/vm/web-01 cpu.usage.average` — og bruker, bare hvis du tillater det, rettinger som å slå en VM på igjen. Den registrerer seg som vCenter-et med navnet `VMWARE_VCENTER_NAME`, slik collectoren gjør, og vises på vCenter-ets side **KI → AI-agent** i OneUptime.

- **AI-undersøkelser er på som standard.** Så snart agenten kobler seg til, undersøker OneUptime AI hendelser og varsler på dette vCenter-et med den, og vCenter-ets side **Oversikt** viser agentens status. For å stoppe, sett `ONEUPTIME_AI_INVESTIGATION=false` der agenten kjører (**Endre** under **Hva AI kan gjøre** på AI-agentsiden viser hvordan), eller utelat agenten.
- **vSphere-rollen er den harde grensen.** Undersøkelser logger inn som collectorens bruker **Read-Only** (`VCENTER_USERNAME` / `VCENTER_PASSWORD`), som kan lese og ingenting annet. Rettinger krever en egen bruker for AI-agenten med en rolle som kan slå VM-er på og av og tilbakestille dem (`VirtualMachine.Interact.PowerOn`, `PowerOff` og `Reset`), tildelt bare på mappene AI kan rette, og satt som `ONEUPTIME_AI_VCENTER_USERNAME` / `ONEUPTIME_AI_VCENTER_PASSWORD`.
- Den er **skrivebeskyttet** med mindre du setter `ONEUPTIME_AI_ALLOW_WRITES=true`; `ONEUPTIME_AI_WRITE_TARGETS` (VM- og vertsnavn eller inventarstier) begrenser hva en retting kan røre. Den endrer aldri VM-en som er oppkalt etter verten i `VCENTER_ENDPOINT` — normalt vCenter-appliancen — og kjenner appliancen bare ved det navnet: Når `VCENTER_ENDPOINT` er en IP-adresse, eller appliancens VM har et annet navn, legg den VM-en i `ONEUPTIME_AI_PROTECTED_TARGETS`, sammen med VM-en agenten kjører på. `ONEUPTIME_AI_FIXES` i samme `.env` sier hvordan rettinger kjøres — `ask-for-approval` (en person godkjenner hver enkelt), `automatic` eller `bypass-approval` — og AI-agentsiden viser det skrivebeskyttet ([Hva AI kan gjøre, fastsatt av agenten](/docs/ai/infrastructure-ai-agents#hva-ki-en-kan-gjøre-satt-av-agenten)).
- For å verifisere vCenters sertifikat i stedet for å hoppe over verifiseringen, monterer du CA-en inn i containeren og setter `VCENTER_CA_FILE`; på et vCenter med flere datasentre setter du `GOVC_DATACENTER`.
- Den kjører som UID 1000 uten capabilities og kjører aldri gjesteoperasjoner, snapshots, `esxcli` eller noe som oppretter eller ødelegger en VM. Slett tjenesten `oneuptime-vmware-ai-agent` fra `docker-compose.yml` hvis du ikke bruker OneUptime AI.
- Installasjonen uten Docker har ingen AI-agent: Den leveres bare som containerimage. For å legge til en, kjør den med Docker på en hvilken som helst maskin som når vCenter — last ned `docker-compose.yml`, skriv en `.env` ved siden av med innstillingene fra `/opt/oneuptime-vmware-agent/.env`, i enkle anførselstegn slik Docker Compose vil ha dem, og start AI-agenten alene med `docker compose up -d oneuptime-vmware-ai-agent` (ikke collectoren, som allerede kjører).

Hva den kan kjøre, hvordan rettinger fungerer og hvordan du feilsøker den: [Infrastructure AI Agents](/docs/ai/infrastructure-ai-agents#vmware-vcenter). Agentens README har de nøyaktige kommandoene for rollen for rettinger.

## Feilsøking

:::details Kjør diagnoseskriptet først
Agenten leveres med et skript, [`troubleshoot.sh`](https://oneuptime.com/install/vmware-agent/troubleshoot.sh), som sjekker hele kjeden: container-kjøretiden, om vCenter svarer og godtar legitimasjonen, vCenter-navnet som er stemplet på hver måling, tokenets form, collectorens egne målinger, og om OneUptime godtar inntaksnøkkelen. Den siste sjekken betyr mest. OneUptime avviser en dårlig nøkkel med `401` (`422` for en deaktivert nøkkel eller en nettlesernøkkel), og collectoren behandler begge som permanente: den dropper batchen og logger én `Exporting failed`-feil, som er lett å overse mens containeren forblir sunn. Skriptet spør `GET <url>/otlp/v1/validate` innenfra agentens nettverk for et direkte `200` (gyldig) eller `401` (ugyldig), faller tilbake til `POST /fluentd/v1/logs` på eldre servere og spør etter `<VCENTER_ENDPOINT>/sdk/vimServiceVersions.xml` på samme måte, så DNS-, brannmur- og TLS-feil viser seg akkurat slik collectoren møter dem.

```bash
curl -fsSL https://oneuptime.com/install/vmware-agent/troubleshoot.sh -o troubleshoot.sh
bash troubleshoot.sh    # add -d <dir> if you installed outside /opt/oneuptime-vmware-agent
```

Det avslutter med en dom som navngir den mest sannsynlige årsaken.
:::

:::details Installert uten Docker
Diagnoseskriptet krever Docker. Uten det kjører collectoren på selve maskinen, så sjekk den samme kjeden direkte: tjenesten og loggen dens, vCenters API på collectorens egen nettverksvei, om OneUptime godtar inntaksnøkkelen (`"valid":true` med `"keyType":"Server"`) og collectorens egne tellere, som den leverer på `127.0.0.1:8890` i stedet for `8888` slik at den kan kjøre ved siden av en annen collector:

```bash
systemctl status oneuptime-vmware-agent --no-pager
sudo journalctl -u oneuptime-vmware-agent -n 100 --no-pager
curl -sk https://<vcenter-host>/sdk/vimServiceVersions.xml
curl -s -H "x-oneuptime-token: <key>" https://<oneuptime-host>/otlp/v1/validate
curl -s http://127.0.0.1:8890/metrics | grep -E 'otelcol_(receiver_accepted|exporter_sent|exporter_send_failed)_metric_points'
```

Loggen leses som containerens, så punktene nedenfor gjelder. En tjeneste som stadig starter på nytt, logger hvorfor: `Failed with result 'resources'` betyr at systemd ikke kan lese `/opt/oneuptime-vmware-agent/.env`, og `cannot unmarshal the configuration` eller `requires positive value` betyr at en verdi i den ikke er en som collectoren godtar. systemd leser `.env` med egne regler, og eldre versjoner (RHEL 8 sin, for eksempel) dropper en omvendt skråstrek selv innenfor enkle anførselstegn: Hold brukernavnet og passordet i doble anførselstegn, der hver `\` skrives `\\` og hver `"` skrives `\"`, den ene formen alle versjoner leser slik den er skrevet. Siden collectoren stoler på maskinens CA-lager, kan du holde TLS-verifiseringen på: Legg vCenters rotsertifikat (`.0`-filene under `certs/lin/` i `https://<vcenter>/certs/download.zip`) til `/usr/local/share/ca-certificates/` med et `.crt`-navn og kjør `update-ca-certificates` på Debian og Ubuntu, eller til `/etc/pki/ca-trust/source/anchors/` og kjør `update-ca-trust` på RHEL; start deretter tjenesten på nytt.
:::

:::details Det vises ikke noe vCenter i OneUptime
1. Les collectorens logger: `docker logs oneuptime-vmware-agent`. En påloggingsfeil (`incorrect user name or password`, `InvalidLogin`) betyr feil legitimasjon, `x509: certificate signed by unknown authority` betyr at TLS-verifisering er på mot et selvsignert sertifikat, `connection refused` eller `no such host` betyr feil `VCENTER_ENDPOINT`, og en `401` ved eksport betyr en dårlig inntaksnøkkel.
2. Sjekk at vCenter svarer fra agentens nettverk. Collector-imaget har verken skall eller curl, så spør fra en container i nettverket dens: `docker run --rm --network container:oneuptime-vmware-agent curlimages/curl -sk https://<vcenter-host>/sdk/vimServiceVersions.xml` skal skrive ut et XML-dokument som nevner `urn:vim25`.
3. Sjekk at `VMWARE_VCENTER_NAME` er satt: vCenter-et finnes ut fra ressursattributtet `vmware.vcenter.name`.
4. Gi det ett innsamlingsintervall: Ingenting sendes før den første fullstendige gjennomgangen av inventaret er ferdig.
:::

:::details vCenter-et vises som frakoblet
Et vCenter blir frakoblet når OneUptime ikke har mottatt noe fra det på 15 minutter; OneUptime sjekker hvert 5. minutt, og tid da OneUptime selv ikke mottok data, teller ikke. Sjekk at collectoren kjører, at loggene ikke viser eksportfeil, og at en innsamling blir ferdig innenfor `VCENTER_COLLECTION_INTERVAL` (se punktet om store inventarer nedenfor). vCenter-et blir tilkoblet igjen med de neste dataene. Et vCenter som en [sonde samler inn](/docs/telemetry/vmware-agentless) sjeldnere enn hvert 5. minutt, blir først frakoblet når to innsamlinger på rad mangler.
:::

:::details x509- eller TLS-feil
vCenter-appliancer presenterer et sertifikat som deres egen VMCA har utstedt, og som ingen Docker-image stoler på. Sett enten `VCENTER_INSECURE_SKIP_VERIFY=true` (det praktiske valget på et privat administrasjonsnettverk), eller erstatt vCenters maskinsertifikat med ett fra en CA som collector-imaget stoler på. **Ikke** pek endepunktet mot en `http://`-URL: vCenter leverer API-et sitt bare over HTTPS.
:::

:::details vCenter avviser påloggingen (401 eller InvalidLogin)
Bruk hele principal-navnet — `oneuptime@vsphere.local`, eller `DOMAIN\user` / `user@domain.example` for en Active Directory-identitetskilde — og sjekk hvordan passordet er skrevet i `.env`. Docker Compose v2 utvider `$VAR`-referanser i verdier uten anførselstegn og i doble anførselstegn, og leser et mellomrom etterfulgt av `#` som starten på en kommentar, så et passord som inneholder `$`, `#`, mellomrom eller anførselstegn, må stå i enkle anførselstegn — `VCENTER_PASSWORD='p@ss$word'` —, som er det `install.sh` skriver. Et passord som selv inneholder et enkelt anførselstegn, skal i doble anførselstegn, med hver `$` skrevet som `$$` og `"` / `\` escapet med en omvendt skråstrek. En låst konto (for mange mislykkede forsøk) avviser også et riktig passord: Sjekk _Administration → Single Sign On → Users and Groups_.
:::

:::details Verter vises, men ingen VM-er, datastores eller klynger (NoPermission)
Rollen Read-Only ble tildelt på vCenter-objektet uten **Propagate to children**, eller på et snevrere objekt enn vCenter-roten. Objekter brukeren ikke kan se, utelates i det stille. Rett tillatelsen på det øverste vCenter-objektet med propagering på; den neste innsamlingen fyller inventaret.
:::

:::details Alle VM-er vises som avslått
Strømtilstanden til en VM utledes fra `vcenter.vm.cpu.*`-datapunkter som kommer i den samme innsamlingen som minne- og diskdatapunktene dens (se [Strømtilstanden til VM-er](#strømtilstanden-til-vm-er)). Hvis du endret `sending_queue.batch` og satte en `max_size` ulik null, deles et stort inventar over flere eksporter, og CPU-datapunktene havner i en annen forespørsel enn resten: Sett tilbake de medfølgende batch-innstillingene.
:::

:::details En vert viser Svarer ikke eller Ingen bruk rapportert
vCenter rapporterer ingen CPU- eller minnebruk for verten, så den er ikke koblet til vCenter eller kjører ikke (se [Hva en verts status sier](#hva-en-verts-status-sier)). Ved **Svarer ikke** sjekker du vertens out-of-band-administrasjon (iDRAC, iLO eller BMC) for en strøm- eller maskinvarefeil og administrasjonsnettverket, og deretter om vSphere HA har startet VM-ene på nytt. **Ingen bruk rapportert** betyr at datasenteret har mistet kontakten med en vert og har andre som er slått av eller i standby, eller at tellingene ikke har kommet fram ennå: visningen **Hosts and Clusters** i vCenter sier hva som gjelder for denne verten.
:::

:::details Store inventarer: trege innsamlinger, feil med vpxd.stats.maxQueryMetrics
Hver innsamling går gjennom hele inventaret og gjør én ytelsesspørring per batch med objekter. For vCenter med tusenvis av VM-er:

- Øk `VCENTER_COLLECTION_INTERVAL` til `5m` eller `10m`. En innsamling som tar lengre tid enn intervallet, hoppes over, ikke overlappet, så et for kort intervall etterlater bare hull.
- Mottakeren ber om opptil `max_query_metrics: 256` entiteter per ytelsesspørring. vCenter begrenser dette med `vpxd.stats.maxQueryMetrics` (256 som standard i vCenter 7 og 8). Hvis en administrator har senket det, logger collectoren `The maximum number of performance metrics per query exceeded`: Senk `max_query_metrics` i `otel-collector-config.yaml` tilsvarende, eller øk vCenter-innstillingen under _vCenter → Configure → Advanced Settings_.
- Følg med på collectorens minne: Den medfølgende `memory_limiter` tillater 512 MiB. Hvis loggen sier at limiteren dropper data, øk `limit_mib` (og gi containeren mer minne).
:::

:::details Overvåke en frittstående ESXi-vert (uten vCenter)
Pek `VCENTER_ENDPOINT` mot selve verten (`https://esxi01.example.com`), med en lokal ESXi-bruker som har rollen Read-Only. Alt én vert vet om, samles inn: verten, VM-ene, datastorene og ressurspoolene. En frittstående vert har ikke noe datasenter- eller klyngeobjekt, så de sidene forblir tomme, og den har ikke noe vCenter-REST-API, så diagnoseskriptet rapporterer sjekken av legitimasjonen som uavklart (collectorens logg har svaret der).
:::

:::details Målinger havner under feil vCenter
OneUptime registrerer et vCenter etter `vmware.vcenter.name`, som agenten tar fra `VMWARE_VCENTER_NAME`. Å endre det etter de første dataene oppretter et nytt vCenter i stedet for å gi det første nytt navn.
:::

:::details Sende målinger uten agenten
vSphere har ingen egen OpenTelemetry-push, så agenten (eller en hvilken som helst OpenTelemetry Collector med `vcenter`-mottakeren) er veien inn. Kjører du allerede collectorer, legg `vcenter`-mottakeren til i en av dem i stedet for å kjøre denne agenten: Kopier `vcenter`-mottakeren og prosessoren `resource` fra den medfølgende `otel-collector-config.yaml` inn i din egen konfigurasjon. Ressursattributtet `vmware.vcenter.name` er det som registrerer vCenter-et i OneUptime, og slettingene av `service.name` / `service.instance.id` hindrer at dataene arkiveres under en tjeneste: Behold begge.
:::

## Neste trinn

:::cards
- [VMware-monitor](/docs/monitor/vmware-monitor): Varsle om verter, VM-er, datastores, klynger, datasentre og vSAN.
- [VMware uten agent](/docs/telemetry/vmware-agentless): La en sonde samle inn vCenter-et i stedet.
- [Infrastructure AI Agents](/docs/ai/infrastructure-ai-agents): Hva VMware-AI-agenten kan kjøre, og hvordan rettinger fungerer.
- [OpenTelemetry-collector på verten](/docs/telemetry/host-otel-collector): Operativsystemets visning inne i VM-ene, eller av agentens maskin.
:::
