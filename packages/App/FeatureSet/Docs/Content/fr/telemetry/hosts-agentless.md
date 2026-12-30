# Hôtes sans agent

Surveillez des serveurs Linux, FreeBSD, OpenBSD et Windows, des hôtes et équipements compatibles SNMP ainsi que des BMC bare-metal sans installer de logiciel sur la machine cible. Une sonde OneUptime interroge chaque hôte à l'aide de commandes en lecture seule et convertit les mesures collectées dans les mêmes métriques OpenTelemetry que celles envoyées par l'[OpenTelemetry Collector](/docs/telemetry/hosts) : toutes les pages **Hôtes**, règles de santé et modèles de [Moniteur d'hôte](/docs/monitor/host-monitor) fonctionnent à l'identique.

:::cards
- [Collecteur ou sonde ?](#collecteur-ou-sonde): Comparer l'interrogation sans agent avec l'OpenTelemetry Collector.
- [Avant de commencer](#avant-de-commencer): Mettre en place une sonde personnalisée et des identifiants en lecture seule à privilèges minimaux.
- [Ajouter un hôte sans agent](#ajouter-un-hôte-sans-agent): Créer un profil d'identifiants, tester la connexion et approuver l'empreinte.
- [Dépannage](#dépannage): Résoudre les erreurs d'empreinte, d'authentification, de droits et de joignabilité.
:::

## Fonctionnement

```mermaid
flowchart TB
    OU["OneUptime"] -->|"interroger les hôtes<br/>toutes les 10 secondes"| P["Votre sonde"]
    P -->|"SSH, WinRM,<br/>SNMP ou Redfish"| H["Hôte Linux, Windows,<br/>SNMP ou BMC"]
    P -->|"Métriques OTLP<br/>sur HTTPS"| OU
    OU --> V["Pages d'hôte, santé<br/>et moniteurs d'hôte"]
```

Toutes les 10 secondes, votre sonde demande à OneUptime la liste des hôtes à collecter et des tests de connexion en attente. Pour chaque hôte à interroger, la sonde se connecte via le protocole configuré à l'aide de requêtes en lecture seule, traduit les relevés en métriques OpenTelemetry standard `system.*`, `process.*`, `systemd.unit.state`, `windows.service.status` et `hw.*`, puis les téléverse vers OneUptime. Toutes les vues d'hôtes, vérifications de santé et modèles d'alerte existants évaluent ces métriques de manière identique à un hôte géré par collecteur.

## Collecteur ou sonde ?

| | OpenTelemetry Collector | Sonde (cette page) |
| --- | --- | --- |
| Logiciel sur l'hôte | `otelcol-contrib` et `opampsupervisor` | Aucun |
| CPU, mémoire, disque, réseau, processus, services | Inclus | Ce que [lit le protocole](#ce-que-lit-chaque-protocole) |
| Matériel bare-metal (alimentations, ventilateurs, température, RAID) | Non inclus | Inclus (BMC Redfish) |
| Journaux système, journaux d'événements Windows, profilage continu | Inclus | Non inclus (passez au collecteur à tout moment) |
| Sens du trafic réseau | HTTPS sortant depuis chaque hôte | Entrant depuis votre sonde vers chaque hôte |
| Rapport maximal par collecte | Aucune limite | 16 Mio |
| Idéal pour | Hôtes de production ayant besoin de journaux et d'une télémétrie fine | Hôtes verrouillés, parcs Windows, équipements anciens, BMC bare-metal |

Vous pouvez basculer n'importe quel hôte entre **Sans agent (sonde)** et **OpenTelemetry Collector** à tout moment depuis la page **Paramètres** de l'hôte, tout en conservant son historique, ses moniteurs, ses étiquettes et ses propriétaires.

### Ce que lit chaque protocole

| | Linux (SSH) | FreeBSD / OpenBSD (SSH) | Windows (WinRM) | SNMP |
| --- | --- | --- | --- | --- |
| CPU, mémoire, swap, temps de fonctionnement | Oui | Oui | Oui | Oui |
| Charge moyenne | Oui | Oui | Non | Avec `UCD-SNMP-MIB` |
| Espace des systèmes de fichiers | Oui | Oui | Oui | Oui |
| Inodes des systèmes de fichiers | Oui | Oui | Non | Non |
| Trafic réseau | Oui | Oui | Oui | Oui |
| Lectures et écritures sur disque | Oui | Oui | Oui | Non |
| Nombre de processus | Par état | Par état | Au total | Au total |
| Principaux processus, une fois activés | Oui | Oui | Oui | Non |
| Services | Unités systemd | Non | Services Windows | Non |

Redfish lit le matériel d'un serveur et rien de son système d'exploitation. Avec SSH et WinRM, ce qu'un hôte n'a pas donné est indiqué avec la raison dans le résultat du test de connexion et sur la page **Paramètres** de l'hôte.

## Avant de commencer

- **Une sonde capable de joindre vos hôtes.** Utilisez une [sonde personnalisée](/docs/probe/custom-probe) déployée dans votre réseau privé. Sur OneUptime Cloud, les sondes partagées ne reçoivent jamais d'identifiants d'hôtes. Sur une installation auto-hébergée, les sondes propres à votre instance peuvent également collecter les données.
- **Des identifiants en lecture seule pour chaque protocole utilisé.** Créez un compte dédié à privilèges minimaux plutôt que d'utiliser `root` ou un administrateur de domaine :

:::tabs
@tab Linux / BSD (SSH)
Créez un utilisateur dédié en lecture seule sans `sudo`, ajoutez la partie publique d'une paire de clés Ed25519 à son fichier `authorized_keys`, puis relevez l'empreinte SSH de l'hôte afin de la vérifier lors de la première connexion :

```bash
sudo useradd --system --create-home --shell /bin/sh oneuptime
sudo -u oneuptime mkdir -p /home/oneuptime/.ssh
sudo -u oneuptime chmod 700 /home/oneuptime/.ssh
# Append your public key to /home/oneuptime/.ssh/authorized_keys with chmod 600
ssh-keygen -lf /etc/ssh/ssh_host_ed25519_key.pub
```

Sous FreeBSD et OpenBSD, créez l'utilisateur en tant que root avec les commandes du système :

```bash
# FreeBSD
pw useradd oneuptime -m -s /bin/sh
# OpenBSD
useradd -m -s /bin/sh oneuptime
# Both, with your public key in oneuptime.pub
install -d -o oneuptime -m 700 /home/oneuptime/.ssh
install -o oneuptime -m 600 oneuptime.pub /home/oneuptime/.ssh/authorized_keys
```

Sur le port TCP `22`, la sonde n'exécute que des commandes de lecture, et jamais `sudo` :

- **Linux :** `uname`, `hostname`, `nproc`, `df`, `ps`, `systemctl`, `cat` et `head`. Elle lit des fichiers de `/proc` et `/etc/os-release`.
- **FreeBSD :** `uname`, `sysctl`, `df`, `swapinfo`, `netstat`, `iostat`, `ifconfig`, `ps`, `date`, `id` et `cat`.
- **OpenBSD :** `uname`, `sysctl`, `vmstat`, `systat`, `df`, `mount`, `swapctl`, `netstat`, `ifconfig`, `ps`, `date` et `cat`.

@tab Windows (WinRM)
Activez WinRM sur HTTPS sur le port TCP `5986` et créez un compte local ou Active Directory dédié. Pour le CPU, la mémoire, les disques, le réseau et les processus, il n'a besoin d'aucun droit d'administrateur :

```powershell
winrm quickconfig -transport:https
Add-LocalGroupMember -Group "Remote Management Users" -Member "oneuptime"
Add-LocalGroupMember -Group "Performance Monitor Users" -Member "oneuptime"
```

Accordez au compte les droits **Enable Account** et **Remote Enable** sur l'espace de noms WMI `root\cimv2` via `wmimgmt.msc` (ou par stratégie de groupe dans un domaine). Sur un contrôleur de domaine, les deux groupes sont des groupes du domaine : ajoutez le compte avec `Add-ADGroupMember`. Préférez **WinRM NTLM** (NTLMv2 sur HTTPS `5986`) à **WinRM Basic**.

Les services Windows demandent davantage. Par le réseau, Windows ne les liste qu'à un administrateur du serveur, ou à un compte qui a reçu [le droit de les lister et de les interroger](https://learn.microsoft.com/windows/win32/services/service-security-and-access-rights). Le mieux est un compte de domaine : par le réseau, Windows retient les droits d'un administrateur local tant que `LocalAccountTokenFilterPolicy` n'est pas défini. Pour vous passer des services, désactivez **Collecter les états des services** sous **Plus de champs**, ou plus tard sur la page **Paramètres** de l'hôte.

@tab SNMP
Configurez `snmpd` sur le port UDP `161` avec un utilisateur SNMPv3 `authPriv` en lecture seule (authentification SHA-256 ou SHA-512 et chiffrement AES-128 ou AES-256). N'utilisez des chaînes de communauté SNMPv2c que sur des réseaux anciens isolés :

```conf title="snmpd.conf"
rouser oneuptime priv
```

La sonde lit les OID standard `SNMPv2-MIB`, `HOST-RESOURCES-MIB`, `UCD-SNMP-MIB` et `IF-MIB`.

@tab BMC bare-metal (Redfish)
Créez un utilisateur **ReadOnly** dans l'interface web du BMC de votre serveur (Dell iDRAC, HPE iLO, Supermicro BMC ou Lenovo XCC), joignable sur le port TCP `443`.

La sonde appelle uniquement des points de terminaison HTTP `GET` sous `/redfish/v1/` et émet les métriques `hw.host.power_state`, `hw.host.health`, `hw.power`, `hw.power_supply.status`, `hw.temperature`, `hw.temperature.status`, `hw.fan.speed`, `hw.fan.status` et `hw.disk.status`, qui fonctionnent avec les modèles d'alerte bare-metal de OneUptime.
:::

## Ajouter un hôte sans agent

:::steps
### Créer un profil d'identifiants

Ouvrez **Produits → Infrastructure → Hôtes → Configuration → Profils d'identifiants** et créez un profil pour votre protocole et votre méthode d'authentification. Enregistrez un profil une fois et réutilisez-le sur autant d'hôtes que nécessaire.

### Ouvrir Ajouter un hôte

Ouvrez **Produits → Infrastructure → Hôtes**, cliquez sur **Ajouter un hôte**, puis sélectionnez **Surveiller sans agent**.

### Choisir un protocole, une sonde et un profil

Choisissez **Linux / BSD (SSH)**, **Windows (WinRM / WMI)**, **SNMP** ou **BMC bare-metal (Redfish)**. Saisissez l'adresse IP ou le nom d'hôte, sélectionnez votre sonde personnalisée et choisissez le profil d'identifiants. Ouvrez **Plus de champs** pour modifier le port, le réglage TLS ou l'intervalle de collecte (de 1 à 60 minutes), et ce qui est collecté : **Collecter les états des services** est activé, et **Collecter les principaux processus** est désactivé tant que vous ne l'activez pas.

### Tester la connexion et approuver l'empreinte

Cliquez sur **Tester la connexion**. La sonde se connecte à l'hôte, vérifie l'authentification et indique le système d'exploitation détecté, le nombre de cœurs CPU, la mémoire et les systèmes de fichiers. Elle indique aussi ce qu'elle n'a pas pu lire et pourquoi, par exemple les services d'un hôte sans systemd, ou sous Windows sans le droit de les lire.

Pour les hôtes SSH et les certificats auto-signés WinRM HTTPS ou Redfish, le premier test s'arrête avant d'envoyer les identifiants (ou échoue lors de la validation du certificat) et affiche l'empreinte SHA-256 de l'hôte. Vérifiez l'empreinte sur l'hôte, puis cliquez sur **Approuver cette empreinte et retester**.

### Enregistrer et démarrer la surveillance

Cliquez sur **Enregistrer et démarrer la surveillance**. La fiche de l'hôte s'ouvre avec sa carte d'état **Collecte de données sans agent (sonde)** indiquant **Collecte en cours** dès que la première interrogation réussit.
:::

## Ajouter plusieurs hôtes à la fois

### Importation en masse (CSV ou liste)

Ouvrez **Ajouter un hôte → Surveiller sans agent** et passez à **Importation en masse (CSV / liste)** pour intégrer jusqu'à 250 hôtes en un seul lot avec un protocole, une sonde et un profil d'identifiants communs. Collez un hôte par ligne ou un CSV comportant des colonnes facultatives :

```csv title="hosts.csv"
address,name,port,trusted_fingerprint
10.0.1.10,web-prod-01,22,
10.0.1.11,web-prod-02,22,SHA256:47DEQpj8HBSa+/TImW+5JCeuQeRkm5NMpJWZG3hSuFU
10.0.1.12,db-prod-01,2222,
```

### Infrastructure as Code (Terraform)

`HostCredentialProfile` et `Host` sont tous deux exposés via l'API OneUptime et le fournisseur Terraform, avec tous les attributs secrets marqués en écriture seule et sensibles :

```hcl title="agentless-hosts.tf"
resource "oneuptime_host_credential_profile" "linux_ssh" {
  name            = "Linux Prod SSH"
  protocol        = "SSH"
  auth_method     = "SshKey"
  username        = "oneuptime"
  ssh_private_key = var.oneuptime_ssh_private_key
}

resource "oneuptime_host" "web_prod_01" {
  name                           = "web-prod-01"
  host_identifier                = "web-prod-01"
  collection_method              = "Probe"
  collection_protocol            = "SSH"
  collection_address             = "10.0.1.10"
  collection_port                = 22
  collection_probe_id            = var.custom_probe_id
  host_credential_profile_id     = oneuptime_host_credential_profile.linux_ssh.id
  collection_interval_in_minutes = 1

  # Top processes are off by default. maxProcesses is how many to read, 25 if left out.
  collection_options = jsonencode({ collectProcesses = true, maxProcesses = 50 })
}
```

## Sécurité et épinglage d'empreintes

- **Identifiants chiffrés en écriture seule.** Les mots de passe, clés privées SSH, phrases secrètes SSH, chaînes de communauté SNMP et clés SNMPv3 sont chiffrés au repos et ne sont jamais renvoyés par l'API ni par le tableau de bord. Ils ne sont déchiffrés en mémoire qu'au moment d'être transmis en HTTPS à la sonde affectée.
- **Épinglage strict de l'identité.** Les clés d'hôte SSH et les certificats TLS (WinRM HTTPS et Redfish) ne sont jamais acceptés aveuglément. Épinglez une empreinte SHA-256 une seule fois ; si la clé ou le certificat de l'hôte change par la suite, la collecte se met immédiatement en pause avec `HostKeyChanged` ou `CertificateChanged` jusqu'à ce que vous vérifiiez la nouvelle empreinte et cliquiez sur **Approuver la nouvelle empreinte et réessayer**.
- **Protection automatique contre les verrouillages.** En cas de `AuthenticationFailed`, OneUptime met immédiatement en pause l'interrogation planifiée au lieu de réessayer des identifiants erronés, évitant ainsi les verrouillages de comptes Active Directory et les bannissements `fail2ban`. Corrigez le profil d'identifiants puis cliquez sur **Réessayer**.

## Basculer entre une sonde et le collecteur

Ouvrez la page **Paramètres** de n'importe quel hôte :

- Sur un hôte sans agent, cliquez sur **Passer au collecteur**, puis exécutez sur la machine la commande de la page **Collecteur** de l'hôte. Elle installe l'[OpenTelemetry Collector](/docs/telemetry/hosts) pour collecter les journaux, les journaux d'événements Windows ou le profilage continu, et indique quel hôte est la machine (`--host-name`) : l'hôte garde son historique, ses moniteurs, ses étiquettes et ses propriétaires, quel que soit le nom que la machine se donne.
- Sur un hôte avec collecteur, cliquez sur **Basculer vers Sans agent (sonde)**, choisissez un protocole, une sonde et un profil d'identifiants, puis arrêtez le collecteur une fois la première interrogation de la sonde réussie.

## Référence

| Paramètre | Valeur par défaut | Limite ou remarques |
| --- | --- | --- |
| Collecter toutes les | 1 minute | Minutes entières de 1 à 60. Un hôte lu moins souvent que toutes les 5 minutes ne passe à **Ne remonte plus de données** que lorsque deux relevés de suite manquent, et non après 15 minutes, et son moniteur [Host Stopped Reporting](/docs/monitor/host-monitor) attend aussi longtemps. |
| Collectes simultanées par sonde | 16 | Les collectes plus lentes ne s'empilent jamais |
| Rapport maximal par collecte | 16 Mio | Utilisez l'OpenTelemetry Collector pour les hôtes plus volumineux |
| Délais d'expiration des tests de connexion | 90 secondes pour démarrer, 120 secondes d'exécution | Jusqu'à 10 tests actifs par projet |
| Principaux processus collectés | Aucun tant que vous n'activez pas **Collecter les principaux processus**, puis 25 | De 1 à 100, avec `maxProcesses` dans les `collectionOptions` de l'hôte, par l'API ou Terraform |
| Importation CSV en masse | 1 lot | Jusqu'à 250 hôtes par importation |

## Dépannage

:::details La clé d'hôte ou le certificat TLS n'est pas approuvé ou a changé
Lorsque l'hôte présente une clé SSH non épinglée (`HostKeyUntrusted`) ou un certificat TLS auto-signé (`CertificateUntrusted`), vérifiez son empreinte SHA-256 sur la machine cible puis approuvez-la dans OneUptime. Si la clé ou le certificat a tourné (`HostKeyChanged` ou `CertificateChanged`), confirmez que la rotation était volontaire, puis cliquez sur **Approuver la nouvelle empreinte et réessayer** sur la page **Paramètres** de l'hôte.
:::

:::details Échec de l'authentification et collecte mise en pause
OneUptime met automatiquement l'interrogation en pause en cas de `AuthenticationFailed` afin d'éviter les verrouillages Active Directory et les bannissements `fail2ban`. Vérifiez le nom d'utilisateur, le domaine, la clé ou les clés SNMPv3 sous **Hôtes → Configuration → Profils d'identifiants**, puis cliquez sur **Réessayer** sur la page **Paramètres** de l'hôte.
:::

:::details Accès refusé lors de la lecture des métriques ou des services
Vérifiez que l'utilisateur Linux peut lire `/proc` et exécuter `systemctl list-units`, que le compte Windows appartient aux groupes `Remote Management Users` et `Performance Monitor Users` avec un accès en lecture seule à `root\cimv2`, ou que l'utilisateur Redfish dispose du rôle **ReadOnly**. Quand une partie seulement est refusée, comme les services Windows, le reste est collecté, et la page **Paramètres** de l'hôte indique ce qui manque et pourquoi.
:::

:::details Hôte injoignable ou délai de connexion dépassé
Vérifiez que votre sonde personnalisée peut joindre l'hôte cible sur TCP `22` (SSH), TCP `5986` (WinRM HTTPS), UDP `161` (SNMP) ou TCP `443` (Redfish), et que les pare-feu de l'hôte autorisent le trafic provenant de l'adresse IP de la sonde.
:::

:::details La sonde n'a pas pris en charge le test de connexion
Vérifiez que la sonde personnalisée sélectionnée est connectée et mise à jour vers une version de OneUptime prenant en charge la collecte d'hôtes sans agent. Un test expire au bout de 90 secondes si aucune sonde ne le prend en charge.
:::

:::details Un hôte apparaît deux fois dans la liste après son passage au collecteur
Le collecteur a été installé avec une commande qui n'indique pas quel hôte est la machine, comme celle d'**Ajouter un hôte**, et la machine se donne un autre nom que celui de l'hôte dans OneUptime : par exemple `web-prod-01` et non `web-prod-01.example.com`. Exécutez sur la machine la commande de la page **Collecteur** du premier hôte, puis supprimez le second. Pour un collecteur configuré à la main, définissez plutôt `OTEL_RESOURCE_ATTRIBUTES=oneuptime.host.identifier=NAME` dans son environnement, où `NAME` est le **Nom d'hôte (host.name)** de la page **Paramètres** du premier hôte.
:::

## Étapes suivantes

:::cards
- [Hôtes](/docs/telemetry/hosts): Installer l'OpenTelemetry Collector géré en une seule commande.
- [OpenTelemetry Collector pour hôtes](/docs/telemetry/host-otel-collector): Configurer `otelcol-contrib` manuellement pour les journaux et des scrapers personnalisés.
- [Moniteur d'hôte](/docs/monitor/host-monitor): Alerter sur le CPU, la mémoire, le disque, les services et le matériel BMC bare-metal.
- [Sonde personnalisée](/docs/probe/custom-probe): Déployer une sonde personnalisée au sein de votre réseau privé.
:::
