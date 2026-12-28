# Hosts sin agente

Supervisa servidores Linux, FreeBSD, OpenBSD y Windows, hosts y dispositivos compatibles con SNMP y BMC bare-metal sin instalar software en la máquina de destino. Una sonda de OneUptime consulta cada host con comandos de solo lectura y convierte los datos recopilados en las mismas métricas de OpenTelemetry que envía el [OpenTelemetry Collector](/docs/telemetry/hosts), de modo que todas las páginas de **Hosts**, reglas de estado de salud y plantillas de [Monitor de host](/docs/monitor/host-monitor) funcionan exactamente igual.

:::cards
- [¿Recolector o sonda?](#recolector-o-sonda): Compara el sondeo sin agente con el OpenTelemetry Collector.
- [Antes de empezar](#antes-de-empezar): Configura una sonda personalizada y credenciales de solo lectura con privilegios mínimos.
- [Añadir un host sin agente](#añadir-un-host-sin-agente): Crea un perfil de credenciales, prueba la conexión y confía en la huella.
- [Solución de problemas](#solución-de-problemas): Resuelve errores de huella, autenticación, permisos y conectividad.
:::

## Cómo funciona

```mermaid
flowchart TB
    OU["OneUptime"] -->|"sondear hosts<br/>cada 10 segundos"| P["Tu sonda"]
    P -->|"SSH, WinRM,<br/>SNMP o Redfish"| H["Host Linux, Windows,<br/>SNMP o BMC"]
    P -->|"Métricas OTLP<br/>por HTTPS"| OU
    OU --> V["Páginas de host, salud<br/>y monitores de host"]
```

Cada 10 segundos, tu sonda pregunta a OneUptime por los hosts listos para recopilación y por las pruebas de conexión pendientes. Para cada host correspondiente, la sonda se conecta mediante el protocolo configurado usando consultas de solo lectura, traduce las lecturas a las métricas estándar de OpenTelemetry `system.*`, `process.*`, `systemd.unit.state`, `windows.service.status` y `hw.*`, y las sube a OneUptime. Todas las vistas de Hosts, comprobaciones de estado y plantillas de alerta existentes evalúan esas métricas igual que en un host gestionado con recolector.

## ¿Recolector o sonda?

| | OpenTelemetry Collector | Sonda (esta página) |
| --- | --- | --- |
| Software en el host | `otelcol-contrib` y `opampsupervisor` | Ninguno |
| CPU, memoria, disco, red, procesos, servicios | Incluido | Lo que [lee el protocolo](#qué-lee-cada-protocolo) |
| Hardware bare-metal (fuentes, ventiladores, temperatura, RAID) | No incluido | Incluido (Redfish BMC) |
| Logs del sistema, registros de eventos de Windows, perfiles continuos | Incluido | No incluido (cambia al recolector cuando quieras) |
| Dirección de red | HTTPS saliente desde cada host | Entrante desde tu sonda hacia cada host |
| Informe máximo por recopilación | Sin límite | 16 MiB |
| Ideal para | Hosts de producción que necesitan logs y telemetría profunda | Hosts restringidos, flotas Windows, equipos heredados, BMC bare-metal |

Puedes cambiar cualquier host entre **Sin agente (sonda)** y **OpenTelemetry Collector** en cualquier momento desde la página **Ajustes** del host, conservando su historial, monitores, etiquetas y responsables.

### Qué lee cada protocolo

| | Linux (SSH) | FreeBSD / OpenBSD (SSH) | Windows (WinRM) | SNMP |
| --- | --- | --- | --- | --- |
| CPU, memoria, swap, tiempo de actividad | Sí | Sí | Sí | Sí |
| Carga media | Sí | Sí | No | Con `UCD-SNMP-MIB` |
| Espacio de los sistemas de archivos | Sí | Sí | Sí | Sí |
| Inodos de los sistemas de archivos | Sí | Sí | No | No |
| Tráfico de red | Sí | Sí | Sí | Sí |
| Lecturas y escrituras de disco | Sí | Sí | Sí | No |
| Número de procesos | Por estado | Por estado | En total | En total |
| Procesos principales, si se activan | Sí | Sí | Sí | No |
| Servicios | Unidades systemd | No | Servicios de Windows | No |

Redfish lee el hardware de un servidor y nada de su sistema operativo. Con SSH y WinRM, lo que un host no ha dado aparece con su motivo en el resultado de la prueba de conexión y en la página **Ajustes** del host.

## Antes de empezar

- **Una sonda que pueda alcanzar tus hosts.** Usa una [sonda personalizada](/docs/probe/custom-probe) desplegada en tu red privada. En OneUptime Cloud, las sondas compartidas nunca reciben credenciales de hosts. En una instalación autoalojada, las sondas propias de tu instancia también pueden recopilar datos.
- **Credenciales de solo lectura para cada protocolo que vayas a usar.** Crea una cuenta dedicada con privilegios mínimos en lugar de usar `root` o un administrador de dominio:

:::tabs
@tab Linux / BSD (SSH)
Crea un usuario dedicado de solo lectura sin `sudo`, añade la parte pública de un par de claves Ed25519 a su archivo `authorized_keys` y anota la huella SSH del host para poder verificarla en la primera conexión:

```bash
sudo useradd --system --create-home --shell /bin/sh oneuptime
sudo -u oneuptime mkdir -p /home/oneuptime/.ssh
sudo -u oneuptime chmod 700 /home/oneuptime/.ssh
# Append your public key to /home/oneuptime/.ssh/authorized_keys with chmod 600
ssh-keygen -lf /etc/ssh/ssh_host_ed25519_key.pub
```

En FreeBSD y OpenBSD, crea el usuario como root con los comandos del propio sistema:

```bash
# FreeBSD
pw useradd oneuptime -m -s /bin/sh
# OpenBSD
useradd -m -s /bin/sh oneuptime
# Both, with your public key in oneuptime.pub
install -d -o oneuptime -m 700 /home/oneuptime/.ssh
install -o oneuptime -m 600 oneuptime.pub /home/oneuptime/.ssh/authorized_keys
```

Por el puerto TCP `22`, la sonda solo ejecuta comandos de lectura, y nunca `sudo`:

- **Linux:** `uname`, `hostname`, `nproc`, `df`, `ps`, `systemctl`, `cat` y `head`. Lee archivos de `/proc` y `/etc/os-release`.
- **FreeBSD:** `uname`, `sysctl`, `df`, `swapinfo`, `netstat`, `iostat`, `ifconfig`, `ps`, `date`, `id` y `cat`.
- **OpenBSD:** `uname`, `sysctl`, `vmstat`, `systat`, `df`, `mount`, `swapctl`, `netstat`, `ifconfig`, `ps`, `date` y `cat`.

@tab Windows (WinRM)
Habilita WinRM sobre HTTPS en el puerto TCP `5986` y crea una cuenta local o de Active Directory dedicada. Para la CPU, la memoria, los discos, la red y los procesos no necesita permisos de administrador:

```powershell
winrm quickconfig -transport:https
Add-LocalGroupMember -Group "Remote Management Users" -Member "oneuptime"
Add-LocalGroupMember -Group "Performance Monitor Users" -Member "oneuptime"
```

Concede a la cuenta los permisos **Enable Account** y **Remote Enable** en el espacio de nombres WMI `root\cimv2` mediante `wmimgmt.msc` (o directiva de grupo en un dominio). En un controlador de dominio, los dos grupos son grupos del dominio: añade la cuenta con `Add-ADGroupMember`. Prefiere **WinRM NTLM** (NTLMv2 sobre HTTPS `5986`) frente a **WinRM Basic**.

Los servicios de Windows necesitan más. A través de la red, Windows solo los enumera a un administrador del servidor, o a una cuenta que haya recibido [el derecho a enumerarlos y consultarlos](https://learn.microsoft.com/windows/win32/services/service-security-and-access-rights). Lo mejor es una cuenta de dominio: a través de la red, Windows retiene los derechos de un administrador local mientras `LocalAccountTokenFilterPolicy` no esté definido. Para prescindir de los servicios, desactiva **Recopilar estados de servicios** en **Más campos**, o más adelante en la página **Ajustes** del host.

@tab SNMP
Configura `snmpd` en el puerto UDP `161` con un usuario SNMPv3 `authPriv` de solo lectura (autenticación SHA-256 o SHA-512 y cifrado AES-128 o AES-256). Usa cadenas de comunidad SNMPv2c solo en redes heredadas aisladas:

```conf title="snmpd.conf"
rouser oneuptime priv
```

La sonda lee los OID estándar `SNMPv2-MIB`, `HOST-RESOURCES-MIB`, `UCD-SNMP-MIB` e `IF-MIB`.

@tab BMC bare-metal (Redfish)
Crea un usuario con rol **ReadOnly** en la interfaz web del BMC de tu servidor (Dell iDRAC, HPE iLO, Supermicro BMC o Lenovo XCC), accesible en el puerto TCP `443`.

La sonda llama únicamente a endpoints HTTP `GET` bajo `/redfish/v1/` y emite las métricas `hw.host.power_state`, `hw.host.health`, `hw.power`, `hw.power_supply.status`, `hw.temperature`, `hw.temperature.status`, `hw.fan.speed`, `hw.fan.status` y `hw.disk.status`, compatibles con las plantillas de alerta bare-metal de OneUptime.
:::

## Añadir un host sin agente

:::steps
### Crea un perfil de credenciales

Abre **Productos → Infraestructura → Hosts → Configuración → Perfiles de credenciales** y crea un perfil para tu protocolo y método de autenticación. Guarda un perfil una sola vez y reutilízalo en todos los hosts que necesites.

### Abre Añadir host

Abre **Productos → Infraestructura → Hosts**, haz clic en **Añadir host** y selecciona **Supervisar sin agente**.

### Elige un protocolo, una sonda y un perfil

Elige **Linux / BSD (SSH)**, **Windows (WinRM / WMI)**, **SNMP** o **BMC bare-metal (Redfish)**. Introduce la dirección IP o el nombre de host, elige tu sonda personalizada y selecciona el perfil de credenciales. Abre **Más campos** para cambiar el puerto, la configuración TLS o el intervalo de recopilación (de 1 a 60 minutos), y qué se recopila: **Recopilar estados de servicios** está activado, y **Recopilar procesos principales** está desactivado hasta que lo actives.

### Prueba la conexión y confía en la huella

Haz clic en **Probar conexión**. La sonda se conecta al host, verifica la autenticación e informa del sistema operativo detectado, los núcleos de CPU, la memoria y los sistemas de archivos. También indica qué no ha podido leer y por qué, como los servicios en un host sin systemd, o en Windows sin permiso para leerlos.

En hosts SSH y en certificados autofirmados de WinRM HTTPS o Redfish, la primera prueba se detiene antes de enviar credenciales (o falla la validación del certificado) y muestra la huella SHA-256 del host. Verifica la huella en el host y haz clic en **Confiar en esta huella y volver a probar**.

### Guarda y empieza a supervisar

Haz clic en **Guardar y empezar a supervisar**. El host se abre con su tarjeta de estado **Recopilación de datos sin agente (sonda)** mostrando **Recopilando** en cuanto el primer sondeo tiene éxito.
:::

## Añadir muchos hosts a la vez

### Importación masiva (CSV o lista)

Abre **Añadir host → Supervisar sin agente** y cambia a **Importación masiva (CSV / lista)** para incorporar hasta 250 hosts en un solo lote usando un protocolo, una sonda y un perfil de credenciales compartidos. Pega un host por línea o un CSV con columnas opcionales:

```csv title="hosts.csv"
address,name,port,trusted_fingerprint
10.0.1.10,web-prod-01,22,
10.0.1.11,web-prod-02,22,SHA256:47DEQpj8HBSa+/TImW+5JCeuQeRkm5NMpJWZG3hSuFU
10.0.1.12,db-prod-01,2222,
```

### Infraestructura como código (Terraform)

Tanto `HostCredentialProfile` como `Host` están expuestos mediante la API de OneUptime y el proveedor de Terraform, con todos los atributos secretos marcados como de solo escritura y confidenciales:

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

## Seguridad y fijación de huellas

- **Credenciales cifradas de solo escritura.** Las contraseñas, claves privadas SSH, frases de paso SSH, cadenas de comunidad SNMP y claves SNMPv3 se cifran en reposo y nunca las devuelven la API ni el panel. Solo se descifran en memoria cuando se envían por HTTPS a la sonda asignada.
- **Fijación estricta de identidad.** Las claves de host SSH y los certificados TLS (WinRM HTTPS y Redfish) nunca se aceptan a ciegas. Fija una huella SHA-256 una vez; si la clave o el certificado del host cambia más adelante, la recopilación se pausa al instante con `HostKeyChanged` o `CertificateChanged` hasta que revises la nueva huella y hagas clic en **Confiar en la nueva huella y reintentar**.
- **Protección automática frente a bloqueos.** Ante `AuthenticationFailed`, OneUptime pausa inmediatamente el sondeo programado en lugar de reintentar credenciales incorrectas, evitando bloqueos de cuentas de Active Directory y bloqueos de `fail2ban`. Corrige el perfil de credenciales y haz clic en **Volver a intentar**.

## Cambiar entre una sonda y el recolector

Abre la página **Ajustes** de cualquier host:

- En un host sin agente, haz clic en **Cambiar al recopilador** y ejecuta en la máquina el comando de la página **Recolector** del host. Instala el [OpenTelemetry Collector](/docs/telemetry/hosts) para recopilar logs, registros de eventos de Windows o perfilado continuo, y dice qué host es la máquina (`--host-name`): el host conserva su historial, monitores, etiquetas y responsables, se llame como se llame la máquina a sí misma.
- En un host con recolector, haz clic en **Cambiar a sin agente (sonda)**, elige un protocolo, una sonda y un perfil de credenciales, y detén el recolector cuando el primer sondeo de la sonda tenga éxito.

## Referencia

| Ajuste | Valor predeterminado | Límite o notas |
| --- | --- | --- |
| Recopilar cada | 1 minuto | Minutos enteros de 1 a 60. Un host que se lee con menos frecuencia que cada 5 minutos no pasa a **Sin informar** a los 15 minutos, sino cuando faltan dos lecturas seguidas, y su monitor [Host Stopped Reporting](/docs/monitor/host-monitor) espera lo mismo. |
| Recopilaciones simultáneas por sonda | 16 | Las recopilaciones lentas nunca se acumulan |
| Informe máximo por recopilación | 16 MiB | Usa el OpenTelemetry Collector en hosts más grandes |
| Tiempos de espera de pruebas de conexión | 90 segundos para iniciar, 120 segundos de ejecución | Hasta 10 pruebas activas por proyecto |
| Procesos principales recopilados | Ninguno hasta que actives **Recopilar procesos principales**, luego 25 | De 1 a 100, con `maxProcesses` en las `collectionOptions` del host, por la API o Terraform |
| Importación masiva CSV | 1 lote | Hasta 250 hosts por importación |

## Solución de problemas

:::details La clave del host o el certificado TLS no es de confianza o ha cambiado
Cuando el host presenta una clave SSH sin fijar (`HostKeyUntrusted`) o un certificado TLS autofirmado (`CertificateUntrusted`), verifica su huella SHA-256 en la máquina de destino y confía en ella en OneUptime. Si la clave o el certificado ha rotado (`HostKeyChanged` o `CertificateChanged`), confirma que la rotación fue intencionada y haz clic en **Confiar en la nueva huella y reintentar** en la página **Ajustes** del host.
:::

:::details Error de autenticación y recopilación en pausa
OneUptime pausa automáticamente el sondeo ante `AuthenticationFailed` para evitar bloqueos de Active Directory y de `fail2ban`. Comprueba el usuario, el dominio, la clave o las claves SNMPv3 en **Hosts → Configuración → Perfiles de credenciales** y luego haz clic en **Volver a intentar** en la página **Ajustes** del host.
:::

:::details Permiso denegado al leer métricas o servicios
Verifica que el usuario de Linux puede leer `/proc` y ejecutar `systemctl list-units`, que la cuenta de Windows pertenece a `Remote Management Users` y `Performance Monitor Users` con acceso de solo lectura a `root\cimv2`, o que el usuario de Redfish tiene el rol **ReadOnly**. Si solo se deniega una parte, como los servicios de Windows, se recopila el resto, y la página **Ajustes** del host indica qué falta y por qué.
:::

:::details Host inalcanzable o tiempo de espera de conexión agotado
Confirma que tu sonda personalizada puede llegar al host de destino por TCP `22` (SSH), TCP `5986` (WinRM HTTPS), UDP `161` (SNMP) o TCP `443` (Redfish), y que los cortafuegos del host permiten el tráfico desde la dirección IP de la sonda.
:::

:::details La sonda no recogió la prueba de conexión
Comprueba que la sonda personalizada seleccionada está conectada y actualizada a una versión de OneUptime compatible con la recopilación de hosts sin agente. Una prueba caduca al cabo de 90 segundos si ninguna sonda la recoge.
:::

:::details Un host aparece dos veces en la lista después de cambiarlo al recolector
El recolector se instaló con un comando que no dice qué host es la máquina, como el de **Añadir host**, y la máquina se llama a sí misma de otra forma que el host en OneUptime: por ejemplo, `web-prod-01` y no `web-prod-01.example.com`. Ejecuta en la máquina el comando de la página **Recolector** del primer host y elimina después el segundo. Si configuraste el recolector a mano, define en su lugar `OTEL_RESOURCE_ATTRIBUTES=oneuptime.host.identifier=NAME` en su entorno, donde `NAME` es el **Nombre de host (host.name)** de la página **Ajustes** del primer host.
:::

## Próximos pasos

:::cards
- [Hosts](/docs/telemetry/hosts): Instala el OpenTelemetry Collector gestionado con un solo comando.
- [OpenTelemetry Collector para hosts](/docs/telemetry/host-otel-collector): Configura `otelcol-contrib` manualmente para logs y scrapers personalizados.
- [Monitor de host](/docs/monitor/host-monitor): Recibe alertas sobre CPU, memoria, disco, servicios y hardware BMC bare-metal.
- [Sonda personalizada](/docs/probe/custom-probe): Despliega una sonda personalizada dentro de tu red privada.
:::
