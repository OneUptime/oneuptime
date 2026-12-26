# Guides par constructeur réseau (Sophos, Extreme, Cambium)

Comment surveiller de bout en bout trois parcs courants avec OneUptime : un Sophos Firewall (XGS, SFOS) avec ses tunnels IPsec, ses liens WAN et son SD-WAN ; des commutateurs Extreme Networks (EXOS / Switch Engine et Fabric Engine / VOSS) avec leur fabric ; et des commutateurs cnMatrix et points d'accès Wi-Fi d'entreprise de Cambium Networks, jusqu'au canal et à la puissance d'émission de chaque radio. Il couvre aussi les commutateurs SAN, Brocade Fabric OS et Cisco MDS 9000, jusqu'aux erreurs de chaque port Fibre Channel.

:::cards
- [Sophos Firewall](#sophos-firewall-xgs-sfos): Tunnels, liens WAN, passerelles et SD-WAN.
- [Extreme Networks](#extreme-networks-exos-switch-engine-et-fabric-engine-voss): Les commutateurs, la fabric et son matériel.
- [Cambium Networks](#cambium-networks-wi-fi-dentreprise-et-cnmatrix): Les points d'accès jusqu'à chaque radio, et les commutateurs cnMatrix.
- [Brocade Fabric OS](#brocade-fabric-os): Ports Fibre Channel, optiques, capteurs et événements de la fabric.
- [Cisco MDS 9000](#cisco-mds-9000): Interfaces Fibre Channel, VSAN, slow drain et alarmes de port-monitor.
:::

## Fonctionnement

Chaque guide utilise les mêmes briques :

```mermaid title="Les briques de chaque guide constructeur"
flowchart TB
    Device["Pare-feu, commutateur<br/>ou point d'accès"]
    Probe["Sonde"]
    Snmp["Modèle constructeur :<br/>OID de santé et tables SNMP"]
    Syslog["Syslog : pipeline de journaux,<br/>moniteurs de journaux, règles d'enregistrement"]
    Monitor["Moniteur Équipement réseau<br/>avec les alertes recommandées"]
    Incident["Incidents et alertes"]
    Device -->|"SNMP"| Probe
    Device -->|"Syslog et traps"| Probe
    Probe --> Snmp
    Probe --> Syslog
    Snmp --> Monitor
    Monitor --> Incident
    Syslog --> Incident
```

- Un [équipement réseau](/docs/monitor/network-device-monitor) par boîtier, interrogé par une sonde qui peut le joindre, avec un modèle constructeur qui apporte les bons OID de santé et les bonnes [tables SNMP](/docs/monitor/network-device-monitor#tables-snmp).
- Un moniteur Équipement réseau par équipement pour les alertes. Créez-le depuis la page de l'équipement pour que les [alertes recommandées](/docs/monitor/network-device-monitor#pack-dalertes-recommandé) soient remplies pour vous, y compris une alerte par ligne pour chaque table qui sait à quoi ressemble un état sain. Pour une flotte, une [politique d'alerte](/docs/monitor/network-device-monitor#politiques-dalerte) en maintient un sur chaque équipement.
- Pour ce qu'un constructeur ne rapporte que dans ses journaux : le syslog vers la sonde, que OneUptime lit de lui-même comme des [événements réseau](/docs/monitor/network-events), des [moniteurs de journaux avec Group By](/docs/monitor/logs-monitor#alertes-par-groupe-group-by) pour alerter une fois par tunnel ou par passerelle, et des [règles d'enregistrement de journaux](/docs/telemetry/log-recording-rules) pour tracer les chiffres de ces journaux.

## Sophos Firewall (XGS / SFOS)

| Ce que vous voulez voir | D'où cela vient |
| --- | --- |
| La santé du pare-feu : mémoire, disque, swap, état HA, service IPsec, CPU par cœur | SNMP, avec le modèle constructeur **Sophos Firewall (SFOS / XGS)** |
| Le statut de chaque tunnel IPsec, par son nom | La table SNMP `ipsec_tunnels` (SFOS v20 et suivantes) |
| Le statut, le débit, l'utilisation et les erreurs de chaque lien WAN | Le parcours des interfaces des ports WAN |
| La latence, la perte de paquets et la gigue de chaque lien WAN | Des moniteurs Ping et les interrogations d'équipements depuis les sondes OneUptime |
| Passerelle joignable ou hors service, SLA SD-WAN atteint ou non, changements de route SD-WAN | Le syslog du pare-feu |
| La latence, la gigue et la perte de paquets SD-WAN par passerelle, en graphiques | Des règles d'enregistrement de journaux sur les journaux de SLA SD-WAN |

Sophos ne rapporte la santé des passerelles et du SD-WAN par SNMP dans aucune version de SFOS : elle n'existe que dans les journaux du pare-feu, et dans les alertes de Sophos Central, c'est pourquoi les trois dernières lignes passent par le syslog.

### Enregistrer le pare-feu

:::steps
1. Sur le pare-feu, activez SNMP sous **Administration → SNMP** : ajoutez un utilisateur SNMPv3, ou une communauté v2c, et autorisez l'adresse de la sonde à l'interroger.
2. Dans OneUptime, allez dans **Réseau → Appareils** et cliquez sur **Ajouter l'équipement**. Saisissez l'adresse de gestion du pare-feu, choisissez une sonde qui peut le joindre, et ajoutez les identifiants SNMP sous **SNMP**.
3. Sur la page **Paramètres** de l'équipement, sous **Polling & Data Collection**, appliquez le modèle **Sophos Firewall (SFOS / XGS)** depuis **Vendor Health Template** et ajoutez ses tables depuis **Add a Vendor's Tables**. Ou activez **Appliquer automatiquement le modèle de santé du fabricant**, et la première interrogation fait les deux.
:::

Après l'interrogation suivante, la page **Tables SNMP** de l'équipement liste chaque connexion IPsec avec son statut (active, inactive, partially active), ainsi que les cœurs CPU. SFOS numérote ses cœurs à partir de 196608, c'est pourquoi le CPU vient d'une table plutôt que d'un unique `hrProcessorLoad.1`.

### Alerter sur chaque tunnel IPsec

Sur la page de l'équipement, cliquez sur **Créer un moniteur**. Les alertes recommandées incluent **IPsec Tunnels: row unhealthy**, un critère **Ligne de table SNMP défaillante** sur la table `ipsec_tunnels` avec Row `*` : il ouvre un incident par tunnel inactif, nommé d'après le tunnel, et résout chacun quand son tunnel revient.

Un tunnel que Sophos déclare actif n'a que ses associations de sécurité établies. Pour prouver que du trafic le traverse, ajoutez un [moniteur Ping](/docs/monitor/ping-monitor) depuis une sonde d'un site vers un hôte de l'autre côté de chaque tunnel, et dessinez le tunnel comme lien de site sous **Réseau → Topologie → Liens du site** entre les deux [sites](/docs/monitor/network-sites), lié à ce moniteur : le lien sur la carte prend alors la couleur du moniteur.

### Liens WAN

- **Santé des ports.** Le parcours des interfaces mesure déjà le statut, les bits entrants et sortants, l'utilisation et les erreurs de chaque port WAN. Sur le moniteur du pare-feu, un critère **Interface SNMP hors service** ou **Utilisation de l'interface SNMP (en %)** avec **Interface** réglé sur le nom du port WAN, ou `*` pour chaque port, alerte par lien.
- **Qualité du chemin.** La latence, la perte de paquets et la gigue de chaque lien se mesurent depuis l'extérieur du pare-feu : un moniteur Ping depuis les sondes cloud de OneUptime vers l'adresse publique de chaque lien WAN, et un moniteur Ping depuis une sonde du site vers la passerelle de chaque fournisseur d'accès. Des critères de perte de paquets et de gigue sur ces moniteurs alertent par lien, et **Réseau → Topologie → Matrice de latence** montre chaque sonde face à chaque moniteur d'un coup d'œil.
- **Trafic.** SFOS exporte du NetFlow v5. Envoyez-le à la sonde sur UDP 2055, où le collecteur de flux de la sonde écoute par défaut, et la page **Trafic** de l'équipement montre qui parle à qui sur chaque lien WAN ; [Trafic réseau](/docs/monitor/network-traffic) donne les détails.

### Passerelles et SD-WAN depuis le syslog

:::steps
1. Le récepteur syslog de la sonde est activé par défaut. Il écoute sur le port 5140, en UDP et en TCP (`PROBE_SYSLOG_RECEIVER_PORT` le change) ; publiez le port si la sonde tourne dans Docker. Les messages sont associés à l'équipement réseau dont le nom d'hôte, ou l'une des **Autres adresses**, est l'adresse de l'expéditeur, et apparaissent sur les pages **Événements** et **Journaux** de l'équipement.
2. Sur le pare-feu, sous **System services → Log settings**, ajoutez un serveur syslog qui pointe vers la sonde et ce port, et cochez les types de journal **Event** pour IPsec et les passerelles et le type de journal **SD-WAN** : les journaux de SLA restent désactivés tant qu'il n'est pas coché.
3. Il n'y a rien à analyser. OneUptime lit les champs `key=value` du pare-feu comme des attributs `sophos.*`, et en tire les tunnels, les passerelles, les changements de SLA SD-WAN, les basculements et les connexions sous forme d'[événements réseau](/docs/monitor/network-events). Ouvrez un journal sur la page **Journaux** de l'équipement pour voir les noms d'attributs exacts que produit votre version de SFOS.
4. Sur la page **Événements** de l'équipement, cliquez sur **Créer une alerte** et choisissez une alerte. Elle ouvre un [moniteur de journaux](/docs/monitor/logs-monitor) déjà rempli, avec **Regrouper par attributs** pour que chaque tunnel ou passerelle alerte séparément, et **Résolu par attributs** pour que chaque alerte se ferme quand le pare-feu signale le retour. Les lignes ci-dessous sont les trois pour commencer.
5. Tracez la qualité du SD-WAN : avec la journalisation SD-WAN activée, le pare-feu écrit un résumé de SLA par profil et par passerelle (`latency`, `jitter`, `packet_loss`). Sous **Journaux → Paramètres → Règles d'enregistrement**, créez une règle par chiffre, comme la moyenne de `sophos.latency` groupée par `sophos.gw_name` et `sophos.profile_name`, puis tracez les résultats, ou alertez dessus avec un [moniteur de métriques](/docs/monitor/metrics-monitor) qui groupe par passerelle. [Règles d'enregistrement de journaux](/docs/telemetry/log-recording-rules) détaille cet exemple.
:::

| Alerte | Événement compté | Une alerte par | Fermée par |
| --- | --- | --- | --- |
| Un tunnel VPN tombe | `vpn.tunnel_down` | `vpn.tunnel.name` | `vpn.tunnel_up` |
| Un lien WAN tombe | `gateway.down` | `network.gateway.name` | `gateway.up` |
| Lien SD-WAN en dessous de son SLA | `sdwan.sla_not_met` | `network.gateway.name` | `sdwan.sla_met` |

Les deux premières sont dans la liste **Créer une alerte** ; pour la troisième, ouvrez l'un de ses événements et cliquez sur **Créer une alerte pour cet événement**. Les événements syslog complètent la table SNMP : ils arrivent au moment où un tunnel tombe, tandis que la table attrape aussi un tunnel qui ne s'est jamais établi.

### Traps

Chaque notification Sophos est le même trap, `sfosNotification` (`1.3.6.1.4.1.2604.5.1.8.1.1`), avec l'événement en texte dans `sfosTrapMessage` (`1.3.6.1.4.1.2604.5.1.8.1.2`). Pour alerter sur un type d'événement, combinez **Trap SNMP reçu (OID du trap)** Égal à `1.3.6.1.4.1.2604.5.1.8.1.1` avec **Valeur de varbind du trap SNMP** sur cette varbind, Contient `IPSec` par exemple. Réglez la destination des traps du pare-feu sur SNMP v2c, ou sur SNMPv3 avec l'utilisateur avec lequel OneUptime relève le pare-feu : le récepteur de traps de la sonde accepte les traps v1, v2c et v3.

## Extreme Networks (EXOS / Switch Engine et Fabric Engine / VOSS)

| Ce que vous voulez voir | D'où cela vient |
| --- | --- |
| EXOS : CPU, température et son alarme, état de l'alimentation, alimentations, ventilateurs, mémoire par emplacement, membres de la pile | Le modèle **Extreme Networks EXOS / Switch Engine** |
| Fabric Engine : CPU et mémoire par emplacement, capteurs de température, ventilateurs, alimentations, session vIST, nombre d'I-SID | Le modèle **Extreme Networks Fabric Engine / VOSS** |
| Chaque adjacence Fabric Connect (IS-IS), nommée par son voisin | La table `isis_adjacencies` du modèle Fabric Engine |
| Les ports, les voisins LLDP, la carte du réseau | Le parcours des interfaces, sur les deux |

### Quel modèle

Fabric Engine sur le matériel universel d'Extreme (les séries 5000 et 7000) rapporte le même numéro d'entreprise qu'EXOS : seule sa description système (`7520-48Y-8C-FabricEngine (9.0.4.0)`) dit quel système d'exploitation tourne. OneUptime lit les deux, si bien que l'application automatique et la suggestion de la page de l'équipement choisissent le bon modèle, et les anciens commutateurs VSP rapportent l'arborescence Avaya/Nortel et sont reconnus directement comme Fabric Engine.

### Alertes sur la fabric et le matériel

Les alertes recommandées sur un commutateur Fabric Engine incluent **Fabric Adjacencies (IS-IS): row unhealthy**, un incident par voisin dont l'adjacence n'est pas établie. Fabric Engine envoie aussi un trap quand une adjacence change, `rcnIsisPlsbAdjStateTrap` (`1.3.6.1.4.1.2272.1.21.0.281`), et un critère **Trap SNMP reçu (OID du trap)** sur celui-ci alerte en quelques secondes, avant l'interrogation suivante.

Les alimentations, les ventilateurs, les capteurs de température et les membres de la pile sont des tables qui déclarent leurs valeurs saines, si bien que chacune reçoit une alerte par ligne dans les alertes recommandées.

### Flux et Wi-Fi

EXOS et Fabric Engine exportent des flux en sFlow et en IPFIX. Envoyez le sFlow à la sonde sur UDP 6343, ou l'IPFIX sur UDP 4739, et la page **Trafic** de l'équipement montre son trafic ; voir [Trafic réseau](/docs/monitor/network-traffic).

Les points d'accès IQ Engine (HiveOS) et ExtremeCloud IQ Controller ont leurs propres modèles constructeurs, qui remplissent la page **Wi-Fi** de l'équipement. [Constructeurs Wi-Fi pris en charge](/docs/monitor/network-device-monitor#constructeurs-wi-fi-pris-en-charge) les décrit, avec Ubiquiti UniFi, HPE Aruba, TP-Link Omada et Juniper Mist.

## Cambium Networks (Wi-Fi d'entreprise et cnMatrix)

### Points d'accès

:::steps
1. Activez SNMP sur les points d'accès. Dans cnMaestro, SNMP se règle par groupe d'AP : **Configuration → Wi-Fi Profiles → AP Groups → Management → SNMP**. Activez-le avec une communauté de lecture v2c ou un utilisateur SNMPv3.
2. Ajoutez chaque point d'accès avec son adresse de gestion et ces identifiants, et appliquez le modèle **Cambium Networks Enterprise Wi-Fi (cnPilot, XV, XE, XH)**, ou activez l'application automatique.
3. Ouvrez la page **Wi-Fi** de l'équipement. Elle montre combien de radios sont allumées, les clients et les SSID, puis la bande, le canal, la fréquence, la largeur de canal, la puissance d'émission, les clients, le bruit de fond et le temps d'antenne de chaque radio, et chaque SSID avec ses clients. La fréquence est calculée à partir de la bande et du canal ; le point d'accès ne la rapporte pas.
:::

Des alertes utiles, toutes sur la table `wifi_radios` avec Row `*`, pour que chaque radio alerte séparément :

| Alerte | Critère |
| --- | --- |
| Une radio éteinte | **Ligne de table SNMP défaillante**, inclus dans les alertes recommandées |
| La puissance d'émission a changé | **Valeur de table SNMP**, colonne TX Power, Différent de votre puissance prévue |
| Une radio surchargée | **Valeur de table SNMP**, colonne Clients, Supérieur à votre limite |
| Un canal bruyant | **Valeur de table SNMP**, colonne Noise Floor, Supérieur à `-80` |

Chaque valeur numérique d'une radio est aussi une métrique (`oneuptime.monitor.snmp.table.value`, une série par radio et par colonne), si bien que le canal, la puissance et les clients peuvent être tracés dans le temps sur un tableau de bord ; un canal qui change sans cesse, c'est le DFS à l'œuvre.

Cambium ne rapporte le nombre total de clients qu'à partir du firmware 6.5.3 ; les firmwares plus anciens renvoient 0.

### Commutateurs cnMatrix

Le modèle **Cambium Networks cnMatrix** collecte le CPU, la RAM, la flash, la température et la tension d'alimentation, plus les ventilateurs, l'alimentation redondante et la consommation PoE de chaque port sous forme de tables. Les ports et les voisins LLDP viennent du parcours des interfaces, comme sur tout commutateur.

### Alarmes cnMaestro

cnMaestro peut envoyer ses alarmes, comme un point d'accès qui passe hors ligne, à un webhook HTTPS. Pointez-le vers un [moniteur de requêtes entrantes](/docs/monitor/incoming-request-monitor) pour transformer ces alarmes en incidents OneUptime aux côtés des données SNMP.

## Brocade Fabric OS

| Ce que vous voulez voir | D'où cela vient |
| --- | --- |
| État du commutateur, firmware, CPU et mémoire | SNMP, avec le modèle fabricant **Brocade Fabric OS (SAN switches)** |
| L'état du commutateur, ses capteurs et ses unités remplaçables (FRU), ligne par ligne | Les tables `switch_status`, `sensors` et `frus` du modèle |
| Le type de chaque port Fibre Channel, la raison de l'arrêt d'un port arrêté, et ses erreurs, trames rejetées et attentes de crédit par seconde | SW-MIB et FCMGMT-MIB, sur la page **Interfaces** de l'appareil |
| La puissance reçue et émise, la température, la tension et le courant de polarisation de chaque optique | FA-EXT-MIB, sur la carte **Émetteurs-récepteurs** |
| Un lien inter-commutateurs tombé, la fabric segmentée ou reconfigurée, un changement de zoning, une alerte MAPS, une FRU changée | Traps SNMPv3 |

Chaque commutateur et director sous Fabric OS signale un identifiant d'objet système sous `1.3.6.1.4.1.1588.2.1.1`, si bien que le modèle s'applique à tous et à rien d'autre chez Brocade : les commutateurs VDX et SLX gardent leur modèle.

### Configurer SNMP sous Fabric OS

:::steps
1. Ajoutez un utilisateur SNMPv3 avec authentification et chiffrement, SHA et AES : `snmpconfig --set snmpv3` demande l'utilisateur, ses protocoles et ses phrases secrètes.
2. Activez la FA-MIB avec `snmpconfig --set mibCapability`. Elle contient les compteurs d'erreurs 64 bits de chaque port et son optique ; sans elle, un port ne signale que ses erreurs CRC, ses erreurs d'encodage, ses trames de classe 3 rejetées et ses attentes de crédit, en compteurs 32 bits.
3. Dans OneUptime, ajoutez le commutateur avec son adresse de gestion et cet utilisateur. Avec **Appliquer automatiquement le modèle de santé du fabricant** activé, le premier relevé applique le modèle **Brocade Fabric OS (SAN switches)** ; sinon, appliquez-le depuis **Vendor Health Template** sur la page **Paramètres** de l'appareil.
:::

La page **Interfaces** de l'appareil indique ensuite le type de chaque port Fibre Channel, comme E-Port ou F-Port, et pourquoi un port arrêté l'est, comme le dit `switchshow` : No light, No module, Disabled. Sa carte **Ports Fibre Channel** trace par seconde les erreurs, trames rejetées et compteurs de crédit de chaque port.

Les erreurs CRC, les mots de transmission invalides, les pannes de liaison et les pertes de synchronisation et de signal d'un port sont ses erreurs : **Erreurs d'interface SNMP (par seconde)** alerte sur elles, et les alertes recommandées incluent **Fibre Channel port errors**, au-delà d'une erreur en dix secondes. Les trames rejetées et les attentes de crédit ne sont pas des erreurs ; alertez sur l'une d'elles avec **Compteur Fibre Channel SNMP (par seconde)**.

### Virtual Fabrics

Un châssis avec Virtual Fabrics répond pour chaque commutateur logique dans son propre contexte SNMPv3 : `VF:` suivi de l'identifiant de fabric du commutateur logique. Ajoutez un appareil par commutateur logique, tous à l'adresse de gestion du châssis, et renseignez pour chacun le **Contexte SNMP v3** (`VF:128`, `VF:20`) ; un appareil sans contexte lit le commutateur logique par défaut.

### Traps Brocade

Fabric OS envoie ses traps en SNMPv3. Avec `snmpconfig --set snmpv3`, ajoutez la sonde comme destinataire de traps pour l'utilisateur avec lequel OneUptime relève, sur le port UDP 162 : la sonde accepte les traps SNMPv3 des utilisateurs des appareils qu'elle relève (voir [Traps et informs SNMPv3](/docs/monitor/network-device-monitor#traps-et-informs-snmpv3)), et les traps de chaque commutateur logique nomment son contexte, si bien qu'ils ne se déclenchent que sur son appareil. Une mise à jour de Fabric OS peut désactiver à nouveau certains traps : vérifiez-les avec `snmpconfig --show mibCapability` après une mise à jour, et réactivez-en un avec `snmpconfig --enable mibCapability -mib_name SW-MIB -trap_name swFCPortScn`.

Les alertes recommandées sur un commutateur Brocade en comptent une pour chaque événement de fabric qui compte : **Inter-switch link down** (un E-Port qui passe hors ligne), **Fabric segmented**, **Fabric reconfigured**, **Zone configuration changed**, **MAPS alert** et **Field-replaceable unit changed**.

## Cisco MDS 9000

| Ce que vous voulez voir | D'où cela vient |
| --- | --- |
| CPU et mémoire | SNMP, avec le modèle fabricant **Cisco MDS 9000 (SAN switches)** |
| Alimentations, modules et tiroirs de ventilation, ligne par ligne | Les tables `power_supplies`, `modules` et `fan_trays` du modèle |
| Chaque VSAN, avec son état | La table `vsans` du modèle |
| Le type de chaque interface fc, la raison de l'arrêt d'une interface arrêtée, et ses erreurs, trames rejetées, pertes de crédit et attentes de crédit par seconde | CISCO-FC-FE-MIB, sur la page **Interfaces** de l'appareil |
| Les mesures et seuils d'alarme de chaque optique | CISCO-ENTITY-SENSOR-MIB, sur la carte **Émetteurs-récepteurs** |
| Alarmes de port-monitor, liens tombés, changements de zones, de VSAN, de fabric et de FRU | Traps |

Un MDS partage le numéro d'entreprise de Cisco avec tous les autres appareils Cisco : OneUptime le reconnaît donc à son modèle, ou à une description système qui commence par `Cisco NX-OS(tm) m9`, et les commutateurs IOS, IOS-XE et Nexus gardent leur modèle Cisco.

### Configurer SNMP sous NX-OS

:::steps
1. Ajoutez un utilisateur SNMPv3 en lecture seule : `snmp-server user oneuptime network-operator auth sha <auth-passphrase> priv aes-128 <priv-passphrase>`. Le rôle `network-operator` lit et ne peut rien modifier.
2. Envoyez les traps à la sonde sous cet utilisateur : `snmp-server host <probe-address> traps version 3 priv oneuptime`.
3. Activez les traps désactivés par défaut : `snmp-server enable traps zone`, `snmp-server enable traps vsan`, `snmp-server enable traps fcdomain`, `snmp-server enable traps fspf` et, pour les optiques, `snmp-server enable traps link cisco-xcvr-mon-status-chg`.
4. Dans OneUptime, ajoutez le commutateur avec son adresse de gestion et cet utilisateur : le modèle **Cisco MDS 9000 (SAN switches)** s'applique de la même façon.
:::

Les alertes recommandées sur un MDS incluent **Credit loss (slow drain)** et **Timeout discards (slow drain)**, une fois par interface : un hôte ou une baie qui ne rend plus de crédit de tampon ralentit tous les flux derrière lui, et ces compteurs le montrent en premier.

### Alarmes de port-monitor

Une politique de port-monitor d'un MDS déclenche une alarme RMON quand un compteur d'un port franchit son seuil. Les alertes recommandées incluent **Port monitor alarm**, dont l'alerte nomme le compteur et l'interface, comme "Port monitor: Credit loss rising on fc1/5". Une politique qui surveille le slow drain :

```text
port-monitor name slow-drain
  logical-type edge
  counter credit-loss-reco poll-interval 1 delta rising-threshold 1 event 4 falling-threshold 0 event 4
  counter timeout-discards poll-interval 60 delta rising-threshold 200 event 4 falling-threshold 10 event 4
port-monitor activate slow-drain
```

## Dépannage

:::details La table IPsec Tunnels n'a pas de statut
Le statut des tunnels demande SFOS v20 ou ultérieur. Vérifiez aussi que la vue SNMP de vos identifiants inclut l'arborescence d'entreprise de Sophos (`1.3.6.1.4.1.2604`) : un utilisateur v3 restreint ne voit souvent que le groupe système et IF-MIB.
:::

:::details Aucun syslog n'arrive du pare-feu
La sonde écoute le syslog sur le port 5140, en UDP et en TCP, sauf si elle a été démarrée avec `PROBE_SYSLOG_RECEIVER_ENABLED=false` : publiez ce port, ou votre `PROBE_SYSLOG_RECEIVER_PORT`, si la sonde tourne dans Docker. Les messages sont associés à un équipement par l'adresse de l'expéditeur : le nom d'hôte du pare-feu dans OneUptime, ou l'une de ses **Autres adresses**, doit donc être l'adresse depuis laquelle il envoie le syslog ; d'ici là, ils sont listés sur la page **Événements** du réseau comme **Pas encore un appareil**.
:::

:::details Un commutateur Fabric Engine a reçu le modèle EXOS
Le modèle est choisi d'après la description système du commutateur. Vérifiez que l'aperçu de l'équipement affiche une description qui nomme Fabric Engine (comme `7520-48Y-8C-FabricEngine (9.0.4.0)`) ; si c'est le cas, retirez les OID et tables EXOS et appliquez **Extreme Networks Fabric Engine / VOSS** depuis **Vendor Health Template**.
:::

:::details Les points d'accès Cambium indiquent 0 client
Le nombre total de clients demande le firmware 6.5.3 ou ultérieur. Sur un firmware plus ancien, les radios rapportent toujours leur canal, leur puissance et leur bruit de fond.
:::

## Étapes suivantes

:::cards
- [Surveillance des équipements réseau](/docs/monitor/network-device-monitor): Tout ce qu'un équipement collecte, et chaque critère sur lequel il peut alerter.
- [Événements réseau](/docs/monitor/network-events): Ce que dit le syslog de chaque constructeur, sous forme d'événements et d'alertes.
- [Pipelines de journaux](/docs/telemetry/log-pipelines): Découper les journaux de pare-feu en attributs.
- [Surveillance des journaux](/docs/monitor/logs-monitor): Alerter une fois par tunnel ou par passerelle.
:::
