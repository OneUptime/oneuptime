# Copias de seguridad

Haz copias de seguridad de un OneUptime autoalojado en un almacenamiento de tu propiedad, según una programación, y restáuralas desde el Admin Dashboard. Una copia de seguridad contiene PostgreSQL, con tus proyectos, monitores, incidentes, páginas de estado y usuarios, y ClickHouse, con tus logs, trazas y métricas. Las copias se conservan los días que elijas, las más antiguas se eliminan por ti y cualquier copia se puede restaurar en el mismo lugar. Las copias de seguridad forman parte de la Edición Enterprise.

:::cards
- [Configurar copias de seguridad](#configurar-copias-de-seguridad): Elige un destino, pruébalo y define una programación.
- [Destinos](#destinos): Lo que pide cada destino recomendado.
- [Restaurar una copia de seguridad](#restaurar-una-copia-de-seguridad): Qué se reemplaza y cómo se protegen los datos actuales.
- [Mudarse a un servidor nuevo](#mudarse-a-un-servidor-nuevo): Restaura las copias de una instalación en otra.
:::

## Cómo funciona una copia de seguridad

```mermaid title="Una copia de seguridad, paso a paso"
flowchart TB
    start["Hora programada<br/>o Hacer copia ahora"] --> check["Comprobar el destino"]
    check --> postgres["Hacer copia de PostgreSQL"]
    postgres --> clickhouse["Hacer copia de ClickHouse"]
    clickhouse --> verify["Comprobar la copia"]
    verify --> retention["Eliminar copias antiguas"]
```

- **Coherente.** PostgreSQL se vuelca en una sola transacción, así que el volcado es la base de datos tal como estaba en un momento dado, mientras OneUptime sigue funcionando. ClickHouse copia cada tabla tal como estaba cuando leyó sus partes.
- **Directo al destino.** La salida de `pg_dump` se envía al almacenamiento a medida que se escribe, y ClickHouse escribe su propia copia en el almacenamiento. No se escribe nada en el disco del servidor, sea cual sea el tamaño de los datos.
- **Comprobada.** Antes de que una copia cuente, el volcado en el destino debe tener el tamaño que se escribió, `pg_restore` debe poder leer de nuevo desde el destino el índice del volcado, y el registro de ClickHouse de su copia debe estar ahí. Esto demuestra que el volcado es un archivo de `pg_dump` completo, no que sus datos se restauren: eso lo demuestra un [simulacro de restauración](#simulacros-de-restauración). El SHA-256 del volcado se guarda con la copia, y una restauración lo comprueba antes de reemplazar nada. Una copia que falla o se cancela elimina lo que escribió, así que el destino solo contiene copias completas.
- **Cifrada.** Las copias llegan al almacenamiento por HTTPS, salvo que introduzcas un endpoint `http://`. Amazon S3, Google Cloud Storage, Azure Blob Storage y Cloudflare R2 cifran todo lo que guardan; en otro almacenamiento, activa el cifrado en reposo del bucket. Las credenciales del destino se guardan cifradas y no se vuelven a mostrar.
- **De una en una.** En toda la instalación se ejecuta una sola copia, restauración o simulacro de restauración a la vez. Las demás esperan su turno: una copia programada a la que le toca mientras otra se ejecuta empieza en cuanto esa termina.
- **Repetida tras un reinicio.** Cuando OneUptime se reinicia durante una copia programada, como ocurre en una actualización, la copia se vuelve a ejecutar 10 minutos después. Se repite una sola vez: si esa ejecución también se interrumpe, la siguiente copia se hace según la programación. Lo que escribió la copia interrumpida se elimina cuando no se le ha añadido nada durante 6 horas, porque ClickHouse puede seguir escribiéndolo.
- **Un destino para cada instalación.** Un servidor que funciona con una copia de la base de datos de esta instalación, por ejemplo para probar una actualización, tiene los mismos ajustes de copia de seguridad: guarda sus copias en el mismo destino y elimina allí las antiguas. Desactiva sus copias de seguridad programadas o dale un destino propio.

Cada copia de seguridad es una carpeta propia dentro de la carpeta del destino (`oneuptime/backups/` salvo que elijas otra), con el nombre de la hora en que empezó, en UTC:

```text
oneuptime/backups/20261024T020000Z-3f2a9c1b/manifest.json
oneuptime/backups/20261024T020000Z-3f2a9c1b/postgres.dump
oneuptime/backups/20261024T020000Z-3f2a9c1b/clickhouse/
```

`manifest.json` se escribe al final: indica qué contiene la copia y qué versión de OneUptime la hizo.

## Antes de empezar

- **La Edición Enterprise**, con una licencia que incluya las copias de seguridad. Las copias se ejecutan durante el periodo de prueba y el de gracia. Sin licencia no se hace ninguna copia nueva, y restaurar y eliminar copias sigue funcionando. Consulta [Edición Enterprise](/docs/self-hosted/enterprise).
- **Un administrador principal.** Las copias de seguridad se configuran en el Admin Dashboard.
- **Un bucket o contenedor solo para copias de seguridad**, y credenciales que puedan leer, escribir, listar y eliminar en él.
- **Un destino al que también llegue ClickHouse.** ClickHouse escribe su copia en el almacenamiento por sí mismo, así que su red debe llegar al almacenamiento, igual que la de OneUptime.
- **Para restaurar PostgreSQL, un usuario de base de datos que pueda crear bases de datos.** Una restauración escribe en una base de datos nueva junto a la activa. El PostgreSQL que viene con OneUptime se conecta como superusuario, que puede hacerlo.

## Configurar copias de seguridad

:::steps
### Abrir la página de copias de seguridad

En el Admin Dashboard, ve a **Ajustes → Copias de seguridad** y haz clic en **Configurar copias de seguridad**.

### Elegir adónde van las copias

Elige uno de los destinos recomendados. Lo que pide cada uno está en [Destinos](#destinos).

### Rellenar la conexión

Rellena lo que pide el destino. Una carpeta, una región y los ajustes que la mayoría deja como están esperan en **Más campos**, y **Guía de configuración** abre la sección del destino en esta página.

### Probar el destino

Haz clic en **Probar el destino**. OneUptime escribe, lee, lista y elimina un pequeño archivo de prueba, comprueba que `pg_dump` puede copiar tu PostgreSQL y pide a ClickHouse que escriba una copia de prueba de las definiciones de sus tablas. No se guarda nada, y una comprobación que falla indica qué cambiar.

### Elegir cuándo se hacen las copias

Elige **Con qué frecuencia** y la hora en **A las (UTC)**, y para las copias semanales el **Día de la semana**. **Conservar las copias de seguridad (días)** es 30 salvo que lo cambies. Desactiva **Hacer copia también de ClickHouse** para copiar solo PostgreSQL.

### Empezar a hacer copias

Haz clic en **Empezar a hacer copias**. La primera copia se hace a la siguiente hora programada, y **Hacer copia ahora** inicia una al momento.
:::

Después, la página muestra cómo van las copias: cuándo se hizo la última, cuánto ocupó y cuánto tardó, y cuándo se hará la siguiente. Una copia en curso muestra el paso en que está, y **Ver pasos** muestra cada paso mientras se ejecuta.

## Destinos

| Destino | Almacenamiento | Inicia sesión con |
| --- | --- | --- |
| [Amazon S3](#amazon-s3) | Amazon S3 | Una clave de acceso |
| [Cloudflare R2](#cloudflare-r2) | Almacenamiento compatible con S3 | Un token de API de R2 |
| [Backblaze B2](#backblaze-b2) | Almacenamiento compatible con S3 | Una clave de aplicación |
| [Wasabi](#wasabi) | Almacenamiento compatible con S3 | Una clave de acceso |
| [MinIO](#minio) | Almacenamiento compatible con S3 | Una clave de acceso |
| [Google Cloud Storage](#google-cloud-storage) | Google Cloud Storage | Una clave HMAC |
| [Azure Blob Storage](#azure-blob-storage) | Azure Blob Storage | Un token SAS o una clave de acceso |
| [Otro almacenamiento compatible con S3](#otro-almacenamiento-compatible-con-s3) | Almacenamiento compatible con S3 | Una clave de acceso |

Una clave para Amazon S3 u otro almacenamiento compatible con S3 necesita `s3:PutObject`, `s3:GetObject`, `s3:ListBucket`, `s3:DeleteObject` y `s3:AbortMultipartUpload` sobre la carpeta, y nada más:

```json
{
  "Version": "2012-10-17",
  "Statement": [
    {
      "Effect": "Allow",
      "Action": "s3:ListBucket",
      "Resource": "arn:aws:s3:::my-backups"
    },
    {
      "Effect": "Allow",
      "Action": [
        "s3:PutObject",
        "s3:GetObject",
        "s3:DeleteObject",
        "s3:AbortMultipartUpload"
      ],
      "Resource": "arn:aws:s3:::my-backups/oneuptime/backups/*"
    }
  ]
}
```

### Amazon S3

| Campo | Qué escribir |
| --- | --- |
| **Bucket** | El bucket donde se escriben las copias. Úsalo solo para copias de seguridad. |
| **Región** | La región del bucket. Empieza en `us-east-1`. |
| **ID de clave de acceso** | Una clave de acceso con los permisos de arriba. |
| **Clave de acceso secreta** | El secreto de la clave. |
| **Carpeta** | En **Más campos**. Si se deja vacío, las copias van a `oneuptime/backups/`. |

Amazon S3 cifra cada archivo que almacena, y OneUptime se lo pide (SSE-S3) para cada archivo que escribe.

También sirve un bucket con Object Lock y una retención predeterminada: con los permisos de arriba, la clave de OneUptime no puede cambiar ni quitar un archivo antes de que termine esa retención, así que tus copias están a salvo incluso de quien se haga con este servidor. **Conservar las copias de seguridad (días)** sigue quitando las copias antiguas de la lista, pero en un bucket así solo oculta sus archivos. Amazon S3 los conserva, y los cobra, hasta que termina la retención del bucket y una regla de ciclo de vida del bucket elimina las versiones no actuales. Para recuperar una copia, quita en Amazon S3 los marcadores de eliminación de sus archivos y elige después **Buscar copias de seguridad**.

### Cloudflare R2

Escribe como **Endpoint** la dirección de la API S3 de tu cuenta, `https://<account-id>.r2.cloudflarestorage.com`, que está en la configuración del bucket en R2. Después escribe el **Bucket**, y el **ID de clave de acceso** y la **Clave de acceso secreta** de un token de API de R2 que pueda leer y escribir objetos en él. Volver a leer copias desde R2 no cuesta nada.

### Backblaze B2

Escribe como **Endpoint** el endpoint S3 del bucket, que aparece en su página Buckets en Backblaze, por ejemplo `https://s3.us-west-004.backblazeb2.com`. Después escribe el **Bucket**, y el ID y la clave de una clave de aplicación como **ID de clave de acceso** y **Clave de acceso secreta**. La región se obtiene del endpoint.

### Wasabi

Escribe como **Endpoint** la URL del servicio de la región del bucket, por ejemplo `https://s3.us-east-1.wasabisys.com`, y después el **Bucket** y una clave de acceso. La región se obtiene del endpoint.

### MinIO

Escribe como **Endpoint** la dirección de la API S3 de tu servidor MinIO, por ejemplo `https://minio.example.com:9000`, y después el **Bucket** y una clave de acceso cuya política pueda leer, escribir, listar y eliminar en él. Tanto OneUptime como ClickHouse deben llegar a esa dirección.

### Google Cloud Storage

Escribe el **Bucket**, y la **Clave de acceso HMAC** y el **Secreto HMAC** de una cuenta de servicio con el rol Storage Object Admin en el bucket. Crea la clave en la configuración de Cloud Storage, en la pestaña Interoperabilidad. OneUptime y ClickHouse llegan al bucket mediante la API compatible con S3 de Cloud Storage.

### Azure Blob Storage

Escribe la **Cuenta de almacenamiento** y el **Contenedor**, y elige en **Iniciar sesión con** cómo iniciar sesión: un **Token SAS** con permisos de lectura, adición, creación, escritura, eliminación y listado en el contenedor, o una **Clave de acceso** de la cuenta de almacenamiento. Un token SAS se puede limitar al contenedor, así que es la opción más segura. **Nube** y **Carpeta** esperan en **Más campos**.

### Otro almacenamiento compatible con S3

Para Ceph, DigitalOcean Spaces, Hetzner Object Storage y cualquier almacenamiento con una API S3, escribe su dirección S3 como **Endpoint**, y después el **Bucket** y una clave de acceso. **Región**, en **Más campos**, solo hace falta si el almacenamiento la pide. Si se deja vacía, se obtiene del endpoint, o es `us-east-1`. Cuando un punto de conexión interno de Ceph RGW o MinIO utiliza un certificado HTTPS firmado por una CA privada, configure `ssl.trustedCaBundle` en Helm o `TRUSTED_CA_CERTIFICATES_FILE` en Docker Compose para que tanto OneUptime como ClickHouse confíen en él automáticamente sin desactivar la verificación TLS.

## Programación y conservación

| Ajuste | Qué hace |
| --- | --- |
| **Con qué frecuencia** | **Cada hora**, **Cada 6 horas**, **Cada 12 horas**, **Todos los días** o **Cada semana**. Todos los días es adecuado para la mayoría de las instalaciones. |
| **A las (UTC)** | La hora a la que empiezan las copias, en UTC, con tu propia hora al lado. Cada 6 o 12 horas cuentan a partir de ella: a las `02:00`, las copias cada 6 horas se hacen a las 02:00, 08:00, 14:00 y 20:00. Las copias cada hora se hacen a la hora en punto. |
| **Día de la semana** | El día en que se hacen las copias semanales. |
| **Conservar las copias de seguridad (días)** | De 1 a 3650 días. 30 salvo que lo cambies. |
| **Hacer copia también de ClickHouse** | Activado salvo que lo desactives. Siempre se hace copia de PostgreSQL. |
| **Simulacro de restauración semanal** | En **Más campos**. Desactivado salvo que lo actives. Consulta [Simulacros de restauración](#simulacros-de-restauración). |

Después de cada copia se eliminan, en el destino y de la lista, las copias que empezaron hace más de **Conservar las copias de seguridad (días)**, salvo la copia correcta más reciente, que se conserva por antigua que sea. Así, desactivar las copias o una licencia que caduca nunca te deja sin una copia que restaurar.

Con las copias de seguridad programadas activadas, una actualización que tiene migraciones de base de datos por ejecutar hace primero una copia de seguridad de PostgreSQL, que aparece como **Antes de una actualización**: consulta [La copia de seguridad hecha antes de una actualización](/docs/installation/upgrading#la-copia-de-seguridad-hecha-antes-de-una-actualización). También se conserva la más reciente de estas, por antigua que sea, hasta que la copia de seguridad de la siguiente actualización salga bien.

**Desactivar las copias de seguridad programadas**, en el menú de la tarjeta de estado, detiene la programación. **Hacer copia ahora** sigue funcionando y no se elimina ninguna copia. **Activar** vuelve a iniciar la programación.

## Restaurar una copia de seguridad

:::warning Qué reemplaza una restauración
Una restauración reemplaza los datos actuales por los de la copia. Se pierde todo lo que haya cambiado desde que se hizo la copia, salvo que primero hagas una copia de los datos actuales.
:::

:::steps
### Elegir la copia

En la tabla **Copias de seguridad**, haz clic en **Restaurar** en la copia a la que quieres volver. OneUptime comprueba primero la copia: que sus archivos están en el destino y sin cambios, qué versión de OneUptime la hizo y que este servidor puede restaurarla.

### Elegir qué restaurar

Marca **PostgreSQL: proyectos, monitores, incidentes, usuarios**, **ClickHouse: logs, trazas, métricas** o ambos. El diálogo muestra cuántos proyectos, usuarios y monitores contiene la copia y cuántos hay ahora.

### Proteger los datos actuales

**Hacer primero una copia de los datos actuales** está marcado: la restauración empieza con una copia de los datos que reemplaza, para que puedas volver a ellos. Desmárcalo solo si tienes otra copia, porque sin ella la restauración no se puede deshacer.

### Confirmar

Escribe `restore` y haz clic en **Restaurar**.
:::

Una restauración se ejecuta paso a paso, y la página muestra cada uno:

| Paso | Qué ocurre |
| --- | --- |
| **Comprobar la copia de seguridad** | Los archivos de la copia están ahí, y esta instalación puede restaurarla. |
| **Hacer copia de los datos actuales** | Una copia de los datos actuales, salvo que lo hayas desmarcado. |
| **Restaurar PostgreSQL** | La copia se restaura en una base de datos nueva junto a la activa, y se comprueba. |
| **Restaurar ClickHouse** | La telemetría activa se aparta, y la de la copia se restaura en su lugar. |
| **Cambiar a los datos restaurados** | La base de datos restaurada toma el nombre de la activa, en un momento. |
| **Actualizar los datos restaurados** | Las migraciones de base de datos de esta versión se ejecutan sobre los datos restaurados, y el paso dice de quién son los ajustes de copia de seguridad que se conservaron. |
| **Limpiar** | Se elimina lo que se apartó. |

OneUptime sigue funcionando con los datos actuales hasta el cambio, y nada de lo que usa cambia antes. Una restauración que falla o se cancela antes del cambio deja todo como estaba, y una que falla durante el cambio vuelve a poner lo que había apartado. La telemetría que llega mientras se restaura ClickHouse no se almacena. Después de restaurar PostgreSQL, es posible que se cierre tu sesión: inicia sesión con una cuenta que esté en la copia.

Los ajustes de copia de seguridad también están en PostgreSQL. Cuando la copia se hizo en otro destino, por ejemplo una copia de producción restaurada en una instalación de staging, la restauración conserva los propios ajustes de copia de seguridad de esta instalación: su destino, sus credenciales, su programación y su retención. Una restauración que no puede conservarlos desactiva las copias de seguridad programadas, y lo dice. Una copia hecha en el destino de esta instalación, como al trasladarse a un servidor nuevo, trae de vuelta los ajustes de copia de seguridad con los que se hizo. Las credenciales son la excepción: la restauración conserva las de esta instalación, las que acaban de leer la copia, así que una clave cambiada desde que se hizo la copia sigue cambiada.

:::details La restauración dice que la copia se hizo con otro ENCRYPTION_SECRET
Las credenciales que guarda OneUptime, como la clave de un destino, están cifradas con `ENCRYPTION_SECRET`. Configura el `ENCRYPTION_SECRET` con el que se hizo la copia antes de restaurar, o esas credenciales no se podrán leer después, los inicios de sesión con contraseña fallarán y puede que OneUptime no vuelva a arrancar hasta que lo hagas. Para restaurarla de todos modos, marca la casilla que lo indica en el diálogo de restauración.
:::

## Simulacros de restauración

Una copia que se escribió todavía no es una copia que se restaure. Activa **Simulacro de restauración semanal**, en **Más campos**, donde eliges cuándo se hacen las copias, y una vez a la semana OneUptime restaura la copia correcta más reciente, como lo haría una restauración, pero en bases de datos temporales junto a las activas. No cambia nada de lo que usa OneUptime, y las bases de datos temporales se eliminan tanto si el simulacro sale bien como si falla.

| Paso | Qué ocurre |
| --- | --- |
| **Comprobar la copia de seguridad** | La copia correcta más reciente está en el destino, sin cambios, y esta instalación puede restaurarla. |
| **Restaurar PostgreSQL** | El volcado se restaura en una base de datos temporal, se comprueba su SHA-256, y sus proyectos, usuarios, monitores y páginas de estado se cuentan y se comparan con los de la copia. |
| **Restaurar ClickHouse** | La telemetría se restaura en una base de datos temporal, y se cuentan sus tablas y filas. |
| **Limpiar** | Se eliminan las bases de datos temporales. |

El simulacro se ejecuta a la hora de las copias el **Día de la semana** de estas, el domingo salvo que pongas las copias semanales otro día. Espera a la copia que se hace entonces, así que restaura esa copia. La página Copias de seguridad muestra cuándo se ejecuta el simulacro, junto a la programación.

Un simulacro necesita espacio para una segunda copia de los datos. La base de datos temporal de PostgreSQL ocupa en el servidor de PostgreSQL tanto disco como la propia base de datos. ClickHouse solo se restaura cuando su disco tiene libre aproximadamente 1,25 veces el tamaño de la copia. Si no, el paso dice por qué, y el simulacro restaura y comprueba solo PostgreSQL.

La tarjeta de estado muestra cómo fue el último simulacro, **Simulacros de restauración** lista todos los simulacros y **Ver pasos** muestra lo que encontró cada paso. Un simulacro que falla se envía por correo a todos los administradores maestros. Configuración del servidor, en el Admin Dashboard, muestra cuándo salió bien un simulacro por última vez y cuánto tardó la restauración. Con los simulacros activados y ninguno correcto en 30 días, dice que no está demostrado que las copias se puedan restaurar, y Estado de OneUptime lo advierte.

Un simulacro necesita una licencia que incluya las copias de seguridad, como una copia nueva. Cuando OneUptime se reinicia durante un simulacro, sus bases de datos temporales se eliminan, y el siguiente simulacro se ejecuta una semana después. Ese simulacro dice que no se pudo ejecutar, igual que uno que no encontró ninguna copia que restaurar o no pudo crear su base de datos temporal: no dice nada de la copia, y Configuración del servidor no lo cuenta como una restauración fallida.

## Mudarse a un servidor nuevo

:::steps
### Definir primero ENCRYPTION_SECRET

Antes de que el servidor nuevo arranque por primera vez, dale el `ENCRYPTION_SECRET` de la instalación antigua y sus demás claves: en `config.env` en Docker Compose, en los valores del chart en Kubernetes, como explica [Trasladar OneUptime](/docs/installation/move). Una copia se restaura en cualquiera de los dos, así que esto también traslada una instalación de Docker Compose al chart de Helm. Sin el `ENCRYPTION_SECRET` antiguo, las credenciales que contiene la copia no se pueden leer, los inicios de sesión con contraseña fallan y puede que OneUptime no arranque con los datos restaurados.

### Instalar OneUptime en el servidor nuevo

Instala la Edición Enterprise, en la versión que hizo las copias o en una más reciente.

### Configurar el mismo destino

En **Ajustes → Copias de seguridad**, configura el destino donde están tus copias. La página encuentra las copias que ya hay allí y las lista, listas para restaurar. **Buscar copias de seguridad**, en el menú de la tarjeta de estado, vuelve a buscar.

### Restaurar la copia más reciente

Restáurala como se explica arriba. Una copia hecha por una versión anterior de OneUptime se actualiza a esta versión. Una copia hecha por una versión más reciente se puede restaurar cuando actualices.
:::

## Cuando falla una copia

La tarjeta de estado dice **La última copia de seguridad falló**, con el error, y **Ver pasos** muestra el paso en el que se detuvo y por qué. Todos los administradores maestros reciben además un correo, como mucho una vez cada 12 horas mientras las copias sigan fallando. Una restauración o un simulacro de restauración que falla siempre se notifica por correo.

## Solución de problemas

:::details ClickHouse no llega al destino
ClickHouse se conecta al almacenamiento por sí mismo. Deja que su red llegue a la dirección del destino, igual que la de OneUptime, y vuelve a probar el destino.
:::

:::details pg_dump no está o es demasiado antiguo
La imagen Enterprise incluye `pg_dump` y `pg_restore` 16, 17 y 18, que copian PostgreSQL 18 y todas las versiones anteriores. En otra imagen, instala las herramientas cliente de PostgreSQL o configura `BACKUP_POSTGRES_BIN_DIR` con el directorio que las contiene. `pg_dump` debe ser al menos tan reciente como tu servidor PostgreSQL.
:::

:::details Restaurar PostgreSQL requiere un cambio
Una restauración, y también un simulacro de restauración, crea una base de datos, algo que el usuario de base de datos de OneUptime debe tener permitido. Ejecuta esto en PostgreSQL como superusuario, con tu `DATABASE_USERNAME` en lugar de `oneuptime`, y vuelve a restaurar:

```sql
ALTER USER oneuptime CREATEDB;
```
:::

:::details Una copia está en un destino anterior
Después de cambiar de destino, las copias hechas en el anterior siguen en la lista, marcadas como **En un destino anterior**. Vuelve a configurar ese destino para restaurar una, o elimínala de la lista: sus archivos se quedan donde están.
:::

## Próximos pasos

:::cards
- [Edición Enterprise](/docs/self-hosted/enterprise): Licencias y lo que añade la Edición Enterprise.
- [Actualización](/docs/installation/upgrading): Haz una copia antes de cada actualización.
- [Docker Compose](/docs/installation/docker-compose): Ejecuta OneUptime en un solo servidor.
- [Recuperación ante desastres](/docs/installation/disaster-recovery): Lo que puede perder cada copia, y cómo ensayar una restauración.
:::
