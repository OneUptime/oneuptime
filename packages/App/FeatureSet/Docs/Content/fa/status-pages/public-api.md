# API عمومی

هر صفحهٔ وضعیت به مجموعهٔ کوچکی از نقطه‌های پایانی JSON فقط‌خواندنی پاسخ می‌دهد: نمای کلی، یک خلاصه، زمان کارکرد، حادثه‌ها، اپیزودها، رویدادهای تعمیر و نگهداری و اطلاعیه‌هایش. این‌ها همان نقطه‌های پایانی‌ای هستند که خود صفحهٔ وضعیت بارگذاری می‌کند، پس دقیقاً همان چیزی را برمی‌گردانند که بازدیدکننده می‌بیند، و صفحهٔ عمومی به کلید API نیازی ندارد. از آن‌ها برای نمایش وضعیت در برنامهٔ خودتان، یک چت‌بات یا یک نمایشگر دیواری استفاده کنید.

:::cards
- [نقطه‌های پایانی](#نقطههای-پایانی): برای هر چیزی که صفحه نشان می‌دهد یک نقطهٔ پایانی.
- [خواندن نمای کلی](#خواندن-نمای-کلی): کل صفحه در یک درخواست، با curl، Node.js و Python.
- [خواندن خلاصه](#خواندن-خلاصه): وضعیت هر منبع، و آنچه زیر تعمیر و نگهداری است.
- [زمان کارکرد برای یک بازهٔ تاریخ](#زمان-کارکرد-برای-یک-بازهٔ-تاریخ): زمان کارکرد هر منبع و گروه، تا ۹۰ روز.
- [خطاها](#خطاها): معنای هر کد وضعیت.
:::

## یک درخواست چگونه پاسخ می‌گیرد

هر درخواست، صفحهٔ وضعیت را با شناسه‌اش یا با یکی از دامنه‌های سفارشی‌اش نام می‌برد. OneUptime صفحه را پیدا می‌کند، همان قواعد دسترسی را که بازدیدکننده با آن روبه‌رو می‌شود اعمال می‌کند و با JSON پاسخ می‌دهد.

```mermaid title="یک درخواست API صفحهٔ وضعیت چگونه پاسخ می‌گیرد"
flowchart TB
    R["درخواست با شناسه<br/>یا دامنهٔ یک<br/>صفحهٔ وضعیت"] --> F{"شناسهٔ خوش‌ساخت<br/>یا دامنهٔ<br/>تأییدشده؟"}
    F -->|"بله"| A{"صفحه<br/>بایگانی شده؟"}
    F -->|"خیر"| E404["404<br/>Status Page<br/>not found"]
    A -->|"خیر"| IP{"فهرست مجاز IP<br/>فراخواننده را<br/>راه می‌دهد؟"}
    A -->|"بله"| E404
    IP -->|"بله"| P{"صفحه<br/>عمومی است؟"}
    IP -->|"خیر"| E403["403: نشانی IP<br/>مسدود است"]
    P -->|"خیر"| S{"وارد شده، گذرواژه،<br/>یا کلید API؟"}
    P -->|"بله"| OK["200 با JSON"]
    S -->|"بله"| OK
    S -->|"خیر"| E401["401: احراز<br/>هویت نشده"]
```

صفحهٔ خصوصی به مرورگری پاسخ می‌دهد که وارد آن شده یا آن را با گذرواژه‌اش باز کرده باشد، یا به درخواستی از سمت سرور که کلید API پروژه را در هدر `ApiKey` همراه دارد. [محدود کردن اینکه چه کسی صفحه را می‌بیند](/docs/status-pages/index#محدود-کردن-اینکه-چه-کسی-صفحه-را-میبیند) را ببینید.

شناسه‌ای که خوش‌ساخت است ولی به هیچ صفحهٔ وضعیتی تعلق ندارد، همان مسیر صفحهٔ خصوصی را می‌پیماید و پاسخ `401` می‌گیرد. اگر یک صفحهٔ عمومی `401` برگرداند، شناسه را بررسی کنید.

### Reading a private status page with an API key

Server-side integrations and backend proxies can read a private status page by sending a project API key in the `ApiKey` header. The key must belong to the status page's project and have permission to read status pages (such as **Status Page Viewer**, **Viewer**, **Project Member**, **Project Admin**, **Project Owner**, or **Read Project Status Page**), including any label-scoped allow or block rules on the key. See [OneUptime API Reference](/docs/api-reference/api-reference).

```bash
curl -H "ApiKey: $ONEUPTIME_API_KEY" \
  https://oneuptime.com/status-page-api/summary/YOUR_STATUS_PAGE_ID
```

Keep your API key on the server and never embed a project API key in client-side browser code. Private status page responses always carry `Cache-Control: no-store`.

## پیش از شروع

- **شناسهٔ صفحهٔ وضعیت.** صفحه را در داشبورد باز کنید (**صفحات وضعیت ← همه صفحات وضعیت**، سپس همان صفحه). کارت **جزئیات صفحه وضعیت** در **نمای کلی** آن، **شناسه صفحه وضعیت** را نشان می‌دهد.
- **نشانی پایه.** همهٔ نقطه‌های پایانی زیر در مسیر `/status-page-api` قرار دارند:

| جایی که صفحه اجرا می‌شود | نشانی پایه |
| ------------------- | -------- |
| OneUptime Cloud | `https://oneuptime.com/status-page-api` |
| OneUptime با میزبانی شخصی | `https://<your-oneuptime-host>/status-page-api` |
| یک دامنهٔ سفارشی صفحه | `https://status.example.com/status-page-api` |

هر جا در مسیرهای زیر `{statusPageIdOrDomain}` آمده، می‌توانید شناسهٔ صفحه یا یکی از دامنه‌های سفارشی تأییدشده‌اش را بفرستید، مانند `status.example.com`. نقطهٔ پایانی زمان کارکرد فقط شناسه را می‌پذیرد و به دامنه با `401` پاسخ می‌دهد.

## نقطه‌های پایانی

| نقطهٔ پایانی | متدها | چه برمی‌گرداند |
| -------- | ------- | ------- |
| `/overview/{statusPageIdOrDomain}` | `GET`، `POST` | هر آنچه نمای کلی نشان می‌دهد: وضعیت کلی، منابع و گروه‌ها، حادثه‌ها و اپیزودهای فعال، تعمیر و نگهداری زمان‌بندی‌شده، اطلاعیه‌های جاری و داده‌های پشت نوارهای زمان کارکرد. |
| `/summary/{statusPageIdOrDomain}` | `GET`, `POST` | صفحه به‌اختصار: وضعیت کلی‌اش، وضعیت هر منبع و اینکه آیا تعمیر و نگهداری در جریان بر آن اثر می‌گذارد، حادثه‌های فعال، و تعمیر و نگهداری در جریان و پیش رو. |
| `/uptime/{statusPageId}` | `POST` | درصد زمان کارکرد هر منبع و هر گروه، برای یک بازهٔ تاریخ. |
| `/incidents/{statusPageIdOrDomain}` | `GET`، `POST` | حادثه‌هایی که صفحه فهرست می‌کند، با یادداشت‌های عمومی و تغییرات وضعیتشان. |
| `/incidents/{statusPageIdOrDomain}/{incidentId}` | `GET`, `POST` | یک حادثه. |
| `/episodes/{statusPageIdOrDomain}` | `GET`, `POST` | اپیزودهای حادثه که صفحه فهرست می‌کند. |
| `/episodes/{statusPageIdOrDomain}/{episodeId}` | `GET`, `POST` | یک اپیزود. |
| `/scheduled-maintenance-events/{statusPageIdOrDomain}` | `GET`، `POST` | رویدادهای تعمیر و نگهداری که صفحه فهرست می‌کند، با یادداشت‌های عمومی و تغییرات وضعیتشان. |
| `/scheduled-maintenance-events/{statusPageIdOrDomain}/{scheduledMaintenanceId}` | `GET`, `POST` | یک رویداد تعمیر و نگهداری. |
| `/announcements/{statusPageIdOrDomain}` | `GET`، `POST` | اطلاعیه‌هایی که صفحه فهرست می‌کند. |
| `/announcements/{statusPageIdOrDomain}/{announcementId}` | `GET`, `POST` | یک اطلاعیه. |

نقطه‌های پایانی از تنظیمات خود صفحه در کارت **آنچه صفحه وضعیت شما نشان می‌دهد** پیروی می‌کنند ([برگزیدن آنچه روی صفحه نشان داده می‌شود](/docs/status-pages/index#برگزیدن-آنچه-روی-صفحه-نشان-داده-میشود) را ببینید):

- فهرستی که خاموش است، نقطهٔ پایانی خود را رد می‌کند، برای نمونه با `Incidents are not enabled on this status page.`
- هر فهرست تا جایی به عقب برمی‌گردد که تنظیم **نمایش … روز گذشته** آن می‌گوید (به‌طور پیش‌فرض ۱۴). فهرست حادثه‌ها افزون بر این، هر حادثه‌ای را که هنوز حل نشده دربر می‌گیرد، فهرست اپیزودها هر اپیزودی را که هنوز حل نشده، و فهرست تعمیر و نگهداری زمان‌بندی‌شده هر رویدادی را که هنوز در پیش است یا در جریان است.
- با شناسه، یک حادثه، اپیزود، رویداد یا اطلاعیه هر اندازه هم قدیمی باشد برگردانده می‌شود، پس پیوند به یک مورد قدیمی‌تر همچنان کار می‌کند. موردی که صفحه اصلاً نشانش نمی‌دهد، مانند حادثه‌ای روی مانیتوری که در صفحه نیست، به‌صورت فهرستی خالی برمی‌گردد، و اپیزودی که خصوصی یا از صفحه‌های وضعیت پنهان است هم همین‌طور. اپیزودی که هیچ‌یک از حادثه‌هایش در صفحه نیست پاسخ `404` می‌گیرد.

**یک صفحه کدام حادثه‌ها را برمی‌گرداند.** نقطهٔ پایانی حادثه‌ها، حادثه‌های مانیتورهای صفحه را برمی‌گرداند، منهای آن‌هایی که به صفحات وضعیت دیگر محدود شده‌اند، و اگر صفحه فقط حادثه‌های محدودشده به خودش را نشان دهد، منهای هر حادثه‌ای که به این صفحه محدود نشده است ([یک صفحه وضعیت برای هر مخاطب](/docs/status-pages/one-status-page-per-audience) را ببینید). اینکه یک حادثه به کدام صفحه‌ها محدود شده، هرگز بخشی از پاسخ نیست.

**یک صفحه حادثه‌هایش را چگونه می‌چیند.** نمای کلی و فهرست‌های حادثه و اپیزود حالت صفحه را در `incidentListMode` می‌گویند: `GroupedByEpisode`، `Separate`، `IncidentsOnly`، `EpisodesOnly`، یا `None` در نمای کلی صفحه‌ای که هیچ‌کدام را نشان نمی‌دهد. وقتی صفحه هم حادثه‌ها و هم اپیزودها را نشان می‌دهد و **نمایش حوادث مرتبط در اپیزودها** روشن است، هر اپیزود در `episodes` و `activeEpisodes` دارای `incidents` است: حادثه‌هایی از آن که صفحه نشان می‌دهد، جدیدترین اول، هر کدام با `_id`، `title`، `declaredAt`، `incidentSeverity`، `currentIncidentState` و `monitors` خودش. آنگاه حادثه‌ای که با شناسه‌اش خوانده شود دارای `partOfEpisodes` است: هر اپیزودی که جزو آن است، با `_id` و `title` آن. با گروه‌بندی بر اساس اپیزود، یعنی وقتی **نمایش حوادث گروه‌بندی‌شده بر اساس اپیزود** روشن است، صفحه هر اپیزود را به شکل یک کارت می‌کشد و حادثه‌هایش را از کارت‌های حادثه بیرون می‌گذارد، و اپیزودی که هیچ‌کدام از آن حادثه‌ها را ندارد از فهرست‌ها کنار گذاشته می‌شود؛ `incidents` و `activeIncidents` همچنان هر حادثه‌ای را که صفحه نشان می‌دهد در بر دارند، پس خواننده‌ای که اپیزودها را نادیده بگیرد هیچ حادثه‌ای را از دست نمی‌دهد. هر جا حادثه یا اپیزودی `monitors` خود را نام می‌برد، آن‌ها فقط مانیتورهای خود صفحه‌اند. وقتی **نمایش حوادث مرتبط در اپیزودها** خاموش باشد، `incidents` حذف می‌شود (عنوان هیچ حادثهٔ فردی روی اپیزود ارسال نمی‌شود)؛ در حالی که **نمایش حوادث گروه‌بندی‌شده بر اساس اپیزود** روشن باشد، هر اپیزود به‌جای آن `incidentIds` را حمل می‌کند تا خوانندگان همچنان بتوانند آن حوادث را در کارت اپیزود جمع کنند.

## خواندن نمای کلی

نمای کلی یک درخواست برای کل صفحه است. همان داده‌ای است که صفحهٔ وضعیت ترسیم می‌کند، و حداکثر ۱۵ ثانیه قدمت دارد.

روزهای نوارهای زمان کارکرد روزهای UTC هستند، مگر اینکه منطقه زمانی‌ای نام ببرید: `?timezone=Asia/Shanghai` را به یک `GET` اضافه کنید، یا `{"timezone": "Asia/Shanghai"}` را به‌عنوان بدنهٔ یک `POST` بفرستید، تا `uptimeDailyAggregate` و `monitorGroupUptimeDailyAggregate` به روزهای آن منطقه بریده شوند، همان‌طور که صفحهٔ وضعیت برای هر بازدیدکننده درخواست می‌کند. منطقه‌ای که سرور نمی‌شناسد UTC است، و هر دو در `timezone` خود می‌گویند در کدام منطقه بریده شده‌اند. در صفحه‌ای با [ساعات سرویس‌دهی](/docs/status-pages/resources-and-groups#درصدهای-زمان-کارکرد-و-نمودارهای-تاریخچه) این‌ها همیشه روزهای منطقه زمانی همان ساعت‌ها هستند.

`monitorStatusTimelines` تغییرات وضعیت مانیتورهای صفحه را در بازهٔ نوارهای زمان کارکرد در خود دارد، جدیدترین‌ها اول، حداکثر ۱۰٬۰۰۰ مورد: در صفحه‌ای که وضعیت مانیتورهایش مدام عوض می‌شود، بیشتر پاسخ همین است. صفحهٔ وضعیت چیزی از آن‌ها ترسیم نمی‌کند و نمای کلی را بدون آن‌ها درخواست می‌کند، و شما هم می‌توانید: `?monitorStatusTimelines=false` را به یک `GET` اضافه کنید، یا `{"monitorStatusTimelines": false}` را به‌عنوان بدنهٔ یک `POST` بفرستید. نوارها و درصدهای زمان کارکرد از `uptimeDailyAggregate`، `monitorGroupUptimeDailyAggregate` و `monitorGroupMergedDowntime` خوانده می‌شوند، که سرور آن‌ها را از هر تغییر وضعیت اندازه می‌گیرد.

:::tabs
@tab curl
```bash
curl https://oneuptime.com/status-page-api/overview/YOUR_STATUS_PAGE_ID
```
@tab Node.js
```javascript title="status.mjs"
// Node.js 18 or later: fetch is built in. Run with `node status.mjs`.
const statusPageId = "YOUR_STATUS_PAGE_ID";

const response = await fetch(
  `https://oneuptime.com/status-page-api/overview/${statusPageId}`,
);
const body = await response.json();

if (!response.ok) {
  throw new Error(`${response.status}: ${body.error}`);
}

console.log(body.overallStatus?.name); // "Operational"
```
@tab Python
```python title="status.py"
# Python 3, standard library only. Run with `python3 status.py`.
import json
import urllib.request

STATUS_PAGE_ID = "YOUR_STATUS_PAGE_ID"
url = f"https://oneuptime.com/status-page-api/overview/{STATUS_PAGE_ID}"

with urllib.request.urlopen(url, timeout=10) as response:
    overview = json.load(response)

print((overview.get("overallStatus") or {}).get("name"))  # Operational
```
:::

وضعیت کلی، بدترین وضعیت فعلی میان مانیتورها و گروه‌های مانیتور صفحه است، یعنی همانی که بالاترین اولویت را دارد. منابعی که صفحه آن‌ها را **پایش نشده** نشان می‌دهد و در `notMonitoredResourceIds` فهرست شده‌اند، کنار گذاشته می‌شوند. یک وضعیت مانیتور این شکلی است:

```json
{
  "_id": "cc80b385-4190-42a3-ae8b-9b391e90d79f",
  "name": "Operational",
  "color": { "_type": "Color", "value": "#2ab57d" },
  "isOperationalState": true,
  "priority": 1
}
```

### آنچه نمای کلی برمی‌گرداند

| کلید | آنچه در خود دارد |
| --- | ------------- |
| `overallStatus` | وضعیت کلی صفحه، یک وضعیت مانیتور مانند بالا. صفحه‌ای که چیزی ندارد، وضعیتی از پروژه را می‌گیرد که کمترین اولویت را دارد، و صفحه‌ای که همهٔ منابعش **پایش نشده** هستند، `null` می‌گیرد. |
| `statusPage` | تنظیمات عمومی صفحه: عنوان، توضیح، برندینگ و آنچه نشان می‌دهد. در صفحه‌ای با [ساعات سرویس‌دهی](/docs/status-pages/resources-and-groups#درصدهای-زمان-کارکرد-و-نمودارهای-تاریخچه)، `serviceHours` و `serviceHoursTimezone` هم هست، و وقتی تعطیلات کنار گذاشته می‌شوند `serviceHoursExceptHolidays`. |
| `statusPageResources` | هر منبع: نام نمایشی، توضیح، گروه، مانیتور یا گروه مانیتور، و گزینه‌های نمایش آن. |
| `resourceGroups` | گروه‌ها، با `parentStatusPageGroupId` برای گروه‌های تودرتو. |
| `monitorStatuses` | همهٔ وضعیت‌های مانیتور پروژه، از کمترین اولویت تا بیشترین. |
| `monitorGroupCurrentStatuses`، `monitorsInGroup` | وضعیت فعلی هر گروه مانیتور در صفحه، و مانیتورهای درون آن. |
| `notMonitoredResourceIds` | شناسه‌های منابعی که صفحه آن‌ها را **پایش نشده** نشان می‌دهد: مانیتوری که پایشش خاموش است، یا گروه مانیتوری که پایش همهٔ مانیتورهایش خاموش است. منابع `notMonitoredYetResourceIds` هم در این فهرست هستند. این منابع هیچ وضعیتی را تعیین نمی‌کنند، و چنین گروهی در `monitorGroupCurrentStatuses` هیچ مدخلی ندارد. |
| `notMonitoredYetResourceIds` | شناسه‌های منابعی که صفحه آن‌ها را **هنوز پایش نشده** نشان می‌دهد: مانیتوری که هنوز هیچ چیز آن را بررسی نکرده و هنوز در وضعیت عملیاتی‌ای است که هر مانیتور با آن شروع می‌شود، یا گروه مانیتوری که هنوز هیچ‌کدام از مانیتورهایش بررسی نشده است. |
| `uptimeDailyAggregate`، `monitorGroupUptimeDailyAggregate`، `monitorGroupMergedDowntime`، `statusPageHistoryChartBarColorRules` | داده‌هایی که نوارهای زمان کارکرد از آن‌ها ترسیم می‌شوند، و قواعد رنگ نوارهای صفحه. در صفحه‌ای با ساعات سرویس‌دهی، هر روز در `serviceSeconds` می‌گوید چند ثانیه‌اش در آن ساعت‌ها است: `0` در روز تعطیل. |
| `monitorStatusTimelines` | تغییرات وضعیت مانیتورهای صفحه در بازهٔ نوارهای زمان کارکرد، جدیدترین‌ها اول، حداکثر ۱۰٬۰۰۰ مورد. وقتی نمای کلی را بدون آن‌ها درخواست کنید، حذف می‌شوند. |
| `activeIncidents`، `incidentPublicNotes`، `incidentStateTimelines`، `incidentStates` | حادثه‌های حل‌نشده‌ای که صفحه نشان می‌دهد، یادداشت‌های عمومی و تغییرات وضعیتشان، و وضعیت‌های حادثهٔ پروژه. |
| `timelineIncidents` | حادثه‌های درون بازهٔ نوارهای زمان کارکرد، از جمله حل‌شده‌ها، برای راهنمای نوارها. |
| `timelineEpisodes` | در صفحه‌ای که اپیزودها را نشان می‌دهد اما حوادث را نه — یا صفحه‌ای که حوادث را بر اساس اپیزود گروه‌بندی می‌کند در حالی که **نمایش حوادث مرتبط در اپیزودها** خاموش است — آنچه راهنماهای نوارهای آپتایم و گفت‌وگوهای روزانه به‌جای حوادث گروه‌بندی‌شده فهرست می‌کنند: هر اپیزود پشت یک حادثه در بازهٔ نوارها، فقط با `declaredAt` و `monitors` صفحه برای هر یک از حوادث آن که صفحه به‌طور مستقل نشان می‌داد. در سایر صفحات خالی است. |
| `activeEpisodes`, `episodePublicNotes`, `episodeStateTimelines` | همین موارد برای اپیزودهای حادثه. هر اپیزود شامل `monitors` (مانیتورهای صفحه‌ای که حوادث نمایش‌داده‌شدهٔ آن روی آن‌ها هستند) است و تا زمانی که صفحه حوادث را هم نشان می‌دهد، `incidents` (یا در حالت گروه‌بندی با خاموش بودن **نمایش حوادث مرتبط در اپیزودها**، `incidentIds`). |
| `incidentListMode` | اینکه صفحه حادثه‌ها و اپیزودهایش را چگونه می‌چیند: `GroupedByEpisode`، `Separate`، `IncidentsOnly`، `EpisodesOnly` یا `None`. |
| `scheduledMaintenanceEvents`، `scheduledMaintenanceEventsPublicNotes`، `scheduledMaintenanceStateTimelines`، `scheduledMaintenanceStates` | رویدادهای تعمیر و نگهداری که هنوز در پیش‌اند یا در جریان‌اند، یادداشت‌های عمومی و تغییرات وضعیتشان. |
| `timelineScheduledMaintenanceEvents` | رویدادهای تعمیر و نگهداری درون بازهٔ نوارهای زمان کارکرد که آغاز شده‌اند، چه در جریان باشند چه پایان‌یافته، برای راهنمای نوارها و پنجرهٔ گفت‌وگوی هر روز: رویدادهایی که صفحه نشان می‌دهد و یکی از مانیتورهای آن را در بر دارند، هر کدام فقط با مانیتورهای صفحه. |
| `activeAnnouncements` | اطلاعیه‌هایی که اکنون نمایش داده می‌شوند: آغازشده و پایان‌نیافته. |

## خواندن خلاصه

خلاصه همان نمای کلی است که به آنچه یک ابزار پایش از صفحه می‌پرسد کوتاه شده: وضعیت هر منبع، و اینکه آیا یک رویداد تعمیر و نگهداری در جریان بر آن اثر می‌گذارد. هر قدر هم صفحه تاریخچه نشان دهد کوچک می‌ماند، و همان چیزی است که [مانیتور صفحه وضعیت خارجی](/docs/monitor/external-status-page-monitor#صفحههای-وضعیت-oneuptime) یک OneUptime دیگر می‌خواند. از همان حافظهٔ نهانی می‌آید که نمای کلی، پس از همان قاعده‌های دسترسی.

```bash
curl https://oneuptime.com/status-page-api/summary/YOUR_STATUS_PAGE_ID
```

پاسخ:

```json
{
  "overallStatus": {
    "name": "Operational",
    "color": "#2ab57d",
    "isOperational": true
  },
  "resources": [
    {
      "id": "cfffa3c3-fdf3-4cd7-9585-d6d408a14663",
      "name": "Checkout API",
      "groupName": "Core / APIs",
      "currentStatus": {
        "name": "Operational",
        "color": "#2ab57d",
        "isOperational": true
      },
      "isMonitored": true,
      "isUnderMaintenance": true
    }
  ],
  "activeIncidents": [],
  "ongoingScheduledMaintenance": [
    {
      "id": "6a1e2a3b-0f4c-4d5e-8f60-718293a4b5c6",
      "title": "Database upgrade",
      "startsAt": "2026-10-25T02:00:00.000Z",
      "endsAt": "2026-10-25T04:00:00.000Z",
      "state": "Ongoing",
      "affectedResourceIds": ["cfffa3c3-fdf3-4cd7-9585-d6d408a14663"]
    }
  ],
  "upcomingScheduledMaintenance": []
}
```

| کلید | آنچه در خلاصه است |
| --- | -------------- |
| `overallStatus` | وضعیت کلی صفحه، همان‌طور که بنرش نشان می‌دهد: `name`، `color` و `isOperational`. وقتی همهٔ منابع صفحه **پایش نشده** باشند، `null` است. |
| `resources` | هر منبعی که صفحه نشان می‌دهد، به ترتیب صفحه: `name` آن در صفحه، `groupName` آن همراه با گروه‌های بالاتر، `currentStatus` آن، `isMonitored`، و `isUnderMaintenance`. |
| `activeIncidents` | حادثه‌های حل‌نشده‌ای که صفحه نشان می‌دهد، هر کدام با `affectedResourceIds` منبع‌هایی که بر آن‌ها اثر می‌گذارد.در صفحه‌ای که اپیزودها را نشان می‌دهد اما حادثه‌ها را نه، اپیزودهای فعالش، که نمای کلی‌اش آن‌ها را به‌عنوان حادثه‌های فعالش فهرست می‌کند. |
| `ongoingScheduledMaintenance`, `upcomingScheduledMaintenance` | رویدادهای تعمیر و نگهداری در جریان و پیش رو، هر کدام با `affectedResourceIds` خودش. |

وقتی صفحه وضعیت یک منبع را نشان نمی‌دهد، `currentStatus` آن `null` است، و همچنین وقتی `isMonitored` برابر `false` باشد: هیچ چیز منبع را بررسی نمی‌کند، چون پایش مانیتورش خاموش است یا پایش همهٔ مانیتورهای گروه مانیتورش خاموش است، پس صفحه آن را **پایش نشده** نشان می‌دهد، یا هنوز هیچ چیز آن را بررسی نکرده است، پس صفحه آن را **هنوز پایش نشده** نشان می‌دهد. ‏`isUnderMaintenance` تا وقتی `true` است که رویدادی در جریان یکی از مانیتورهای منبع، یا مانیتوری در گروه مانیتورش را نام ببرد، آن مانیتورها در هر وضعیتی که باشند.

## زمان کارکرد برای یک بازهٔ تاریخ

`POST /uptime/{statusPageId}` زمان کارکرد هر منبع و گروه صفحه را میان دو تاریخ برمی‌گرداند. هر دو تاریخ اختیاری‌اند:

| فیلد | پیش‌فرض | توضیح |
| ----- | ------- | ----- |
| `startDate` | ۱۴ روز پیش | تاریخ و زمانی با قالب ISO 8601. |
| `endDate` | اکنون | نباید پیش از `startDate` باشد. بازه حداکثر ۹۰ روز را پوشش می‌دهد. |

:::tabs
@tab curl
```bash
curl -X POST https://oneuptime.com/status-page-api/uptime/YOUR_STATUS_PAGE_ID \
  -H "Content-Type: application/json" \
  -d '{"startDate": "2026-09-01T00:00:00Z", "endDate": "2026-09-30T23:59:59Z"}'
```
@tab Node.js
```javascript title="uptime.mjs"
// Node.js 18 or later. Run with `node uptime.mjs`.
const statusPageId = "YOUR_STATUS_PAGE_ID";

const response = await fetch(
  `https://oneuptime.com/status-page-api/uptime/${statusPageId}`,
  {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({
      startDate: "2026-09-01T00:00:00Z",
      endDate: "2026-09-30T23:59:59Z",
    }),
  },
);
const uptime = await response.json();

for (const group of uptime.groupUptimes) {
  console.log(group.statusPageGroupName, group.uptimePercent);
}
```
@tab Python
```python title="uptime.py"
# Python 3, standard library only. Run with `python3 uptime.py`.
import json
import urllib.request

STATUS_PAGE_ID = "YOUR_STATUS_PAGE_ID"

request = urllib.request.Request(
    f"https://oneuptime.com/status-page-api/uptime/{STATUS_PAGE_ID}",
    data=json.dumps(
        {"startDate": "2026-09-01T00:00:00Z", "endDate": "2026-09-30T23:59:59Z"}
    ).encode(),
    headers={"Content-Type": "application/json"},
    method="POST",
)

with urllib.request.urlopen(request, timeout=10) as response:
    uptime = json.load(response)

for group in uptime["groupUptimes"]:
    print(group["statusPageGroupName"], group["uptimePercent"])
```
:::

پاسخ:

```json
{
  "statusPageResourceUptimes": [
    {
      "statusPageResourceId": {
        "_type": "ObjectID",
        "value": "cfffa3c3-fdf3-4cd7-9585-d6d408a14663"
      },
      "uptimePercent": 99.98,
      "statusPageResourceName": "Checkout API",
      "currentStatus": {
        "_id": "cc80b385-4190-42a3-ae8b-9b391e90d79f",
        "name": "Operational",
        "color": { "_type": "Color", "value": "#2ab57d" },
        "isOperationalState": true,
        "priority": 1
      },
      "isMonitored": true
    }
  ],
  "groupUptimes": [
    {
      "statusPageGroupId": {
        "_type": "ObjectID",
        "value": "df7632c4-c5c0-453c-88bf-9ee3d68d45f2"
      },
      "parentStatusPageGroupId": null,
      "uptimePercent": 99.98,
      "statusPageResourceUptimes": [
        {
          "statusPageResourceId": {
            "_type": "ObjectID",
            "value": "8175534f-aa77-456c-ad5b-b8e7b85876aa"
          },
          "uptimePercent": 99.98,
          "statusPageResourceName": "Web app",
          "currentStatus": {
            "_id": "cc80b385-4190-42a3-ae8b-9b391e90d79f",
            "name": "Operational",
            "color": { "_type": "Color", "value": "#2ab57d" },
            "isOperationalState": true,
            "priority": 1
          },
          "isMonitored": true
        }
      ],
      "statusPageGroupName": "Web",
      "currentStatus": {
        "_id": "cc80b385-4190-42a3-ae8b-9b391e90d79f",
        "name": "Operational",
        "color": { "_type": "Color", "value": "#2ab57d" },
        "isOperationalState": true,
        "priority": 1
      },
      "isMonitored": true
    }
  ],
  "startDate": "2026-09-01T00:00:00.000Z",
  "endDate": "2026-09-30T23:59:59.000Z"
}
```

| کلید | آنچه در خود دارد |
| --- | ------------- |
| `statusPageResourceUptimes` | منابعی که در هیچ گروهی نیستند، همان‌هایی که بازدیدکنندگان بالای صفحه می‌بینند. |
| `groupUptimes` | یک ورودی برای هر گروه. `uptimePercent` و `currentStatus` یک گروه همهٔ منابع زیر آن را، از جمله گروه‌های تودرتو، پوشش می‌دهند؛ `statusPageResourceUptimes` آن فقط منابعی را فهرست می‌کند که مستقیم در آن گروه‌اند. درخت را با `parentStatusPageGroupId` از نو بسازید. |
| `uptimePercent` | با دقت خود منبع یا گروه گرد شده است. `null` وقتی منبع یا گروه درصد زمان کارکرد را نشان نمی‌دهد. |
| `currentStatus` | `null` وقتی منبع یا گروه وضعیت فعلی‌اش را نشان نمی‌دهد. |
| `isMonitored` | `false` وقتی صفحه منبع را **پایش نشده** نشان می‌دهد، و برای یک گروه وقتی همهٔ منابع زیر آن چنین باشند. آنگاه `currentStatus` آن `null` است. |

زمانی قطعی به شمار می‌آید که وضعیت مانیتورش یکی از وضعیت‌های **قطعی به حساب می‌آید** صفحه باشد. در صفحه‌ای با ساعات سرویس‌دهی فقط زمان درون آن به حساب می‌آید، و پاسخ آن را با همان کلیدهای `statusPage` در نمای کلی نام می‌برد.

## حادثه‌ها، اپیزودها، تعمیر و نگهداری و اطلاعیه‌ها

هر یک از این نقطه‌های پایانی، چه فهرستی و چه تک‌مورد، افزون بر `POST` به `GET` هم پاسخ می‌دهد.

:::tabs
@tab curl
```bash
# The incidents the page lists
curl https://oneuptime.com/status-page-api/incidents/YOUR_STATUS_PAGE_ID

# One maintenance event
curl https://oneuptime.com/status-page-api/scheduled-maintenance-events/YOUR_STATUS_PAGE_ID/EVENT_ID
```
@tab Node.js
```javascript title="incidents.mjs"
// Node.js 18 or later. Run with `node incidents.mjs`.
const statusPageId = "YOUR_STATUS_PAGE_ID";

const response = await fetch(
  `https://oneuptime.com/status-page-api/incidents/${statusPageId}`,
);
const { incidents } = await response.json();

for (const incident of incidents) {
  console.log(incident.title, incident.currentIncidentState?.name);
}
```
@tab Python
```python title="incidents.py"
# Python 3, standard library only. Run with `python3 incidents.py`.
import json
import urllib.request

STATUS_PAGE_ID = "YOUR_STATUS_PAGE_ID"
url = f"https://oneuptime.com/status-page-api/incidents/{STATUS_PAGE_ID}"

with urllib.request.urlopen(url, timeout=10) as response:
    incidents = json.load(response)["incidents"]

for incident in incidents:
    print(incident["title"], (incident.get("currentIncidentState") or {}).get("name"))
```
:::

| نقطهٔ پایانی | کلیدهای پاسخ |
| -------- | -------------------- |
| حادثه‌ها | `incidents`، `incidentPublicNotes`، `incidentStateTimelines`، `incidentStates`، `statusPageResources`، `monitorsInGroup`، `incidentListMode` |
| اپیزودها | `episodes`، `episodePublicNotes`، `episodeStateTimelines`، `incidentStates`، `statusPageResources`، `monitorsInGroup`، `incidentListMode` |
| رویدادهای تعمیر و نگهداری | `scheduledMaintenanceEvents`، `scheduledMaintenanceEventsPublicNotes`، `scheduledMaintenanceStateTimelines`، `scheduledMaintenanceStates`، `statusPageResources`، `monitorsInGroup` |
| اطلاعیه‌ها | `announcements`، `statusPageResources`، `monitorsInGroup` |

درخواست تک‌مورد با همان کلیدها پاسخ می‌دهد که همان یک رکورد را در خود دارند.

## خطاها

خطا با یک کد وضعیت و یک بدنهٔ JSON که علت را می‌گوید پاسخ می‌دهد:

```json
{ "error": "You can only get uptime for 90 days. Please select a date range within 90 days." }
```

| وضعیت | چه زمانی |
| ------ | ---- |
| `400` | درخواست چیزی را می‌خواهد که صفحه نشان نمی‌دهد، مانند فهرستی که خاموش است، بازهٔ زمان کارکرد بیش از ۹۰ روز است یا پیش از آغازش پایان می‌یابد، یا هدر `ApiKey` نامعتبر، منقضی یا غیرفعال است. |
| `401` | صفحه خصوصی است و درخواست نه نشست واردشده‌ای، نه گذرواژه و نه هدر `ApiKey` برای آن دارد. شناسهٔ خوش‌ساختی که به هیچ صفحهٔ وضعیتی تعلق ندارد هم پاسخ `401` می‌گیرد. |
| `402` | The `ApiKey` header belongs to a project whose plan does not include API keys. |
| `403` | فهرست مجاز IP صفحه نشانی فراخواننده را دربر ندارد. |
| `404` | شناسه خوش‌ساخت نیست، هیچ دامنهٔ سفارشی تأییدشده‌ای جور نیست، صفحه بایگانی شده است، یا هدر `ApiKey` متعلق به پروژهٔ دیگری است. اپیزودی که هیچ‌یک از حادثه‌هایش در صفحه نیست هم پاسخ `404` می‌گیرد. |
| `422` | The `ApiKey` header belongs to the page's project, but does not have permission to read this status page (or is excluded by label-scoped permissions or a block rule). |

## راه‌های دیگر خواندن یک صفحهٔ وضعیت

- **RSS.** هر صفحهٔ وضعیت `/rss` را ارائه می‌کند، خوراکی از حادثه‌ها و اپیزودها، اطلاعیه‌ها و رویدادهای تعمیر و نگهداری‌اش، که هر کدام همان تاریخی را دارد که صفحه به آن می‌دهد، و حادثه‌هایش همان‌طور چیده می‌شوند که صفحه آن‌ها را می‌چیند. [نشان تعبیه‌شدنی و خوراک RSS](/docs/status-pages/index#نشان-تعبیهشدنی-و-خوراک-rss) را ببینید.
- **llms.txt.** هر صفحهٔ وضعیت در کنار `/rss`، فایل `/llms.txt` را هم ارائه می‌کند که عامل‌های هوش مصنوعی را به خوراک RSS و JSON نمای کلی راهنمایی می‌کند.
- **MCP.** عامل‌های هوش مصنوعی می‌توانند صفحه را از راه سرور MCP در OneUptime به نشانی `https://oneuptime.com/mcp` و بدون کلید API بخوانند، با فرستادن شناسه یا دامنهٔ صفحه به‌عنوان `statusPageIdOrDomain`. این قابلیت به‌طور پیش‌فرض روشن است؛ آن را با **فعال کردن سرور MCP** در **پیشرفته ← اشتراک‌گذاری و گزارش‌ها** (در تب **MCP**) در منوی کناری صفحه خاموش کنید. [سرور MCP](/docs/ai/mcp-server) را ببینید.
- **REST API.** برای ساختن یا تغییر صفحات وضعیت، منابع، مشترکان و اطلاعیه‌ها، از [API در OneUptime](/docs/api-reference/api-reference) با یک کلید API استفاده کنید.

## گام‌های بعدی

:::cards
- [نمای کلی صفحات وضعیت](/docs/status-pages/index): یک صفحهٔ وضعیت چه نشان می‌دهد، و چه کسی می‌تواند آن را ببیند.
- [منابع و گروه‌های صفحه وضعیت](/docs/status-pages/resources-and-groups): منابع و گروه‌هایی که این نقطه‌های پایانی برمی‌گردانند.
- [یک صفحه وضعیت برای هر مخاطب](/docs/status-pages/one-status-page-per-audience): چرا یک صفحه حادثه‌ای را فهرست می‌کند که صفحه‌ای دیگر فهرست نمی‌کند.
- [برندینگ و دامنه‌های صفحه وضعیت](/docs/status-pages/branding-and-domains): صفحه، و این نقطه‌های پایانی، را روی دامنهٔ خودتان ارائه کنید.
:::
