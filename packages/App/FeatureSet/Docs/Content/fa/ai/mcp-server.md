# سرور MCP

سرور MCP در OneUptime به یک دستیار هوش مصنوعی اجازه می‌دهد مستقیماً با پروژهٔ OneUptime شما کار کند. Claude، Cursor، VS Code همراه با GitHub Copilot یا هر کلاینت دیگری از Model Context Protocol (MCP) را وصل کنید و از آن بخواهید یک حادثه را بررسی کند، لاگ‌ها و ردیابی‌ها را جست‌وجو کند، یک هشدار را تأیید کند یا یک مانیتور راه بیندازد: کلاینت ابزارهای OneUptime را با دسترسی‌های شما، یا دسترسی‌های یک کلید API، فراخوانی می‌کند.

:::cards
- [اتصال یک کلاینت](#اتصال-یک-کلاینت): نشانی سرور را به کلاینت بدهید و وارد شوید.
- [ورود با OneUptime](#ورود-با-oneuptime): کلاینت متصل چه کارهایی می‌تواند بکند و چطور اتصال آن را قطع کنید.
- [گرفتن کلید API](#گرفتن-کلید-api): برای عاملی که بدون حضور کسی اجرا می‌شود.
- [رفع اشکال](#رفع-اشکال): مشکلات ورود، دسترسی و اتصال.
:::

این صفحه درباره دستیارهای هوش مصنوعی است که به OneUptime وصل می‌شوند. برای اینکه به‌جای آن OneUptime AI از ابزارهای سرورهای MCP دیگر، مانند سرورهای AWS یا GitHub، استفاده کند، [سرورهای MCP خارجی](/docs/ai/external-mcp-servers) را ببینید.

## چگونه کار می‌کند

سرور MCP بخشی از هر نمونهٔ OneUptime است، در `/mcp` روی همان نشانی داشبورد قرار دارد و با انتقال streamable HTTP کار می‌کند. چیزی برای نصب وجود ندارد.

- **OneUptime Cloud**: `https://oneuptime.com/mcp`
- **خودمیزبان**: `https://your-oneuptime-domain.com/mcp`

```mermaid title="یک کلاینت چگونه به پروژهٔ شما می‌رسد"
flowchart TB
    C["کلاینت<br/>MCP شما:<br/>Claude،<br/>Cursor و<br/>VS Code"] -->|"HTTP به /mcp"| M["سرور MCP<br/>در OneUptime"]
    M --> W{"کلاینت خود را<br/>چگونه معرفی<br/>می‌کند؟"}
    W -->|"وارد شده است"| P["به‌عنوان<br/>شما، در<br/>پروژه‌ای<br/>که برگزیدید"]
    W -->|"یک کلید API"| K["به‌عنوان<br/>کلید، در<br/>پروژهٔ<br/>همان کلید"]
    W -->|"هیچ‌کدام"| U["فقط ابزارهای<br/>صفحهٔ وضعیت عمومی"]
    P --> A["API در<br/>OneUptime،<br/>دقیقاً با همان<br/>دسترسی‌ها"]
    K --> A
```

سرور بی‌حالت است: هیچ شناسهٔ نشستی صادر نمی‌کند و هر درخواست مستقل است، بنابراین پشت متعادل‌کننده‌های بار و با چند نسخهٔ تکراری کار می‌کند.

## ابزارها چه چیزهایی را پوشش می‌دهند

- **مانیتورها**: مانیتورها را بسازید و پیکربندی کنید، وضعیتشان را بررسی کنید و سابقه‌شان را مرور کنید.
- **پاسخ به حادثه**: حادثه‌ها را بسازید، تأیید و حل کنید، یادداشت داخلی یا عمومی بیفزایید و آن‌ها را تا حل شدن دنبال کنید.
- **هشدارها**: هشدارها را تأیید و حل کنید، یادداشت بیفزایید و وضعیت‌ها و شدت‌های هشدار را مدیریت کنید.
- **تیم‌ها و آنکال**: تیم‌ها و سیاست‌های آنکال را مدیریت کنید.
- **صفحه‌های وضعیت**: صفحه‌های وضعیت را مدیریت کنید و اطلاعیه منتشر کنید.
- **تعمیر و نگهداری زمان‌بندی‌شده**: رویدادهای تعمیر و نگهداری را بسازید و مدیریت کنید.
- **تله‌متری**: لاگ‌ها، متریک‌ها، ردیابی‌ها، استثناها، لاگ‌های مانیتور، رویدادهای امنیتی و موارد دیگر را، فقط به‌صورت خواندنی، جست‌وجو کنید.

برای 68 نوع رکورد ابزارهای ساخت، دریافت، فهرست، به‌روزرسانی، حذف و شمارش وجود دارد، برای 9 نوع تله‌متری ابزارهای فهرست و شمارش، و ابزارهایی هم برای پاسخ به حادثه ساخته شده‌اند. نوعی از رکورد که پس از ساخته شدن هیچ فیلدی برای تغییر ندارد، مانند پیوند یک حادثه به یک هشدار، ابزار به‌روزرسانی ندارد. ابزارهای فقط‌خواندنی `readOnlyHint` دارند و هر ابزاری که چیزی را تغییر می‌دهد `destructiveHint` دارد، بنابراین کلاینت می‌تواند فراخوانی‌های فقط‌خواندنی را خودش اجرا کند و پیش از هر تغییری از شما بپرسد. `openWorldHint` ابزارهایی را مشخص می‌کند که از پروژهٔ شما فراتر می‌روند: ابزارهای صفحهٔ وضعیت عمومی؛ تغییراتی که در یک صفحهٔ وضعیت نشان داده و برای مشترکان آن فرستاده می‌شوند، مانند یک حادثهٔ تازه، تغییر وضعیت آن یا یک یادداشت عمومی؛ دعوت‌نامه‌هایی که برای کسانی ایمیل می‌شوند که لازم نیست هنوز در پروژهٔ شما باشند؛ و ابزارهایی که یک مانیتور، یک مخزن داده یا یک ابزار BI می‌سازند یا تغییر می‌دهند، چون OneUptime پس از آن به نشانی‌ای که می‌دهید دسترسی پیدا می‌کند. یک فراخوانی ناموفق ابزار، نه به‌صورت خطای پروتکل MCP، بلکه به‌صورت نتیجهٔ ابزار (`isError: true`) همراه با `statusCode`، جزئیات و یک پیشنهاد برمی‌گردد، تا عامل بتواند خطا را بخواند و خودش را اصلاح کند. به‌طور پیش‌فرض `tools/list` مجموعه منتخب `core` (تا 60 ابزار) را برمی‌گرداند تا کلاینت‌های IDE در محدوده مجاز خود بمانند؛ برای انتخاب گروه‌های ابزار، `?toolsets=core,incidents,monitors,telemetry` یا `?toolsets=all` را به نشانی اضافه کنید. فیلدهای تاریخ و رنگ رشته‌های ساده ISO-8601 (`"2026-07-04T00:00:00Z"`) و رنگ‌های هگز (`"#ff0000"`) را نیز در کنار اشیای تایپ‌شده می‌پذیرند.

## پیش از شروع

- یک نمونهٔ OneUptime: OneUptime Cloud یا خودمیزبان.
- یک کلاینت MCP، مانند Claude Code، Claude، VS Code همراه با GitHub Copilot یا Cursor.
- یک حساب OneUptime برای ورود، یا یک کلید API در OneUptime برای عاملی که بدون حضور کسی اجرا می‌شود. ابزارهای صفحهٔ وضعیت عمومی به هیچ‌کدام نیاز ندارند.
- در OneUptime Cloud، طرح Growth یا بالاتر: اتصال یک کلاینت MCP در همان طرح‌هایی در دسترس است که کلیدهای API.

## اتصال یک کلاینت

فقط نشانی سرور را به کلاینت بدهید و هیچ چیز دیگری. نخستین بار که کلاینت به داده‌های شما نیاز دارد، OneUptime را در مرورگرتان باز می‌کند تا وارد شوید (ببینید [ورود با OneUptime](#ورود-با-oneuptime)). در یک نمونهٔ خودمیزبان، به‌جای `https://oneuptime.com/mcp` از `https://your-oneuptime-domain.com/mcp` استفاده کنید.

:::tabs
@tab Claude Code
```bash
claude mcp add --transport http oneuptime https://oneuptime.com/mcp
```
سپس درون Claude Code دستور `/mcp` را اجرا کنید و برای ورود **oneuptime** را انتخاب کنید.
@tab Claude
در Claude، **Customize → Connectors** را باز کنید، **Add custom connector** را انتخاب کنید و `https://oneuptime.com/mcp` را وارد کنید. Claude نخستین بار که به داده‌های شما نیاز دارد، از شما می‌خواهد وارد OneUptime شوید.
@tab VS Code
این را به پیکربندی MCP خود اضافه کنید (برای جای آن، ببینید [VS Code همراه با GitHub Copilot](#vs-code-همراه-با-github-copilot)). وقتی سرور را راه می‌اندازید، VS Code صفحهٔ OneUptime را برای ورود شما باز می‌کند:
```json
{
  "servers": {
    "oneuptime": {
      "type": "http",
      "url": "https://oneuptime.com/mcp"
    }
  }
}
```
@tab Cursor
```json
{
  "mcpServers": {
    "oneuptime": {
      "url": "https://oneuptime.com/mcp"
    }
  }
}
```
@tab ChatGPT
در ChatGPT، بخش تنظیمات > برنامه‌ها و رابط‌ها را باز کنید، ایجاد را انتخاب کنید و `https://oneuptime.com/mcp` را وارد کنید. ChatGPT نخستین باری که به داده‌های شما نیاز داشته باشد، از شما می‌خواهد وارد OneUptime شوید.
@tab Codex CLI
```bash
codex mcp add oneuptime --url https://oneuptime.com/mcp
```
سپس `codex mcp login oneuptime` را برای ورود اجرا کنید.
@tab Windsurf
```json
{
  "mcpServers": {
    "oneuptime": {
      "serverUrl": "https://oneuptime.com/mcp"
    }
  }
}
```
:::

هر کلاینت دیگری که از مجوزدهی MCP پشتیبانی کند به همین شکل کار می‌کند: نشانی را به آن بدهید و بقیه را خودش پیدا می‌کند. برای پروتکل، ببینید [ورود (OAuth 2.1)](#ورود-oauth-21).

داشبورد هم همین گام‌ها را دارد، با نشانی نمونهٔ شما که از پیش پر شده است: **تنظیمات پروژه** > **هوش مصنوعی** > **سرور MCP**. همچنین در هر منبعی (یک مانیتور، یک حادثه، یک صفحهٔ وضعیت و غیره)، **توسعه‌دهنده** را در منوی کناری آن باز کنید و **دستیارهای هوش مصنوعی** را انتخاب کنید: آن صفحه پرامپت‌هایی هم پیشنهاد می‌کند که منبع و شناسهٔ آن را نام می‌برند، تا دستیار بی‌درنگ آن را پیدا کند. برای منبعی که سرور MCP هنوز ابزاری برایش ندارد، مانند یک گروه پایشگر، صفحه نشان می‌دهد که دستیاری که می‌تواند فرمان اجرا کند، چطور به‌جای آن از راه REST API با آن کار کند.

## ورود با OneUptime

ساده‌ترین راه اتصال این است که فقط نشانی سرور را به کلاینت MCP خود بدهید. نخستین بار که کلاینت به داده‌های شما نیاز دارد، صفحه‌ای از OneUptime را در مرورگرتان باز می‌کند:

:::steps
1. اگر هنوز وارد نشده‌اید، وارد OneUptime شوید.
2. پروژه‌ای را که کلاینت باید در آن کار کند انتخاب کنید.
3. **خواندن و نوشتن** یا **فقط خواندن** را انتخاب کنید.
4. روی **اعطای دسترسی** کلیک کنید.
:::

از آن پس کلاینت در آن پروژه به‌عنوان شما عمل می‌کند. هیچ کلید API برای ساختن، کپی کردن یا چرخاندن وجود ندارد و هیچ رازی در فایل پیکربندی ذخیره نمی‌شود.

آنچه یک کلاینت متصل می‌تواند انجام دهد:

- **دسترسی‌های شما را دارد و هرگز بیشتر.** هر کاری که تیم‌هایتان در پروژه به شما اجازه می‌دهند، همان کاری است که کلاینت می‌تواند بکند. اگر نقش شما تغییر کند یا پروژه را ترک کنید، این از همان درخواست بعدی کلاینت اعمال می‌شود. ترک پروژه همچنین کلاینت را قطع می‌کند: مجوز آن حذف می‌شود و اگر دوباره به پروژه بپیوندید، آن را از نو وصل می‌کنید.
- **فقط خواندنی یعنی فقط خواندنی.** کلاینتی که به‌صورت فقط خواندنی مجوز گرفته، می‌تواند ابزارهای `get_`، `list_` و `count_` را به کار ببرد. ابزارهایی که می‌سازند، به‌روزرسانی می‌کنند، حذف می‌کنند، تأیید می‌کنند یا حل می‌کنند، هم از سوی سرور MCP و هم از سوی API در OneUptime که پشت آن است رد می‌شوند. هرگز نمی‌توانید به کلاینت دسترسی‌ای بیش از آنچه خواسته است بدهید.
- **برای یک پروژه است.** برای استفاده از پروژهٔ دیگر، کلاینت را دوباره وصل کنید و آن پروژه را انتخاب کنید.
- **فقط از راه سرور MCP کار می‌کند.** توکن دسترسی کلاینت فقط در نقطهٔ پایانی MCP پذیرفته می‌شود و هیچ جای دیگری نه. نمی‌توان با آن مستقیماً REST API در OneUptime را فراخوانی کرد.
- **مدیران نمونه هم رفتار ویژه‌ای ندارند.** کلاینتی که یک مدیر ارشد وصل کرده، همان دسترسی‌هایی را دارد که تیم‌های آن شخص در پروژه می‌دهند، نه دسترسی به کل نمونه.

### مدیریت کلاینت‌های متصل

هر کلاینتی که با ورود وصل شده باشد در **تنظیمات پروژه** > **هوش مصنوعی** > **سرور MCP**، زیر **کلاینت‌های MCP متصل** فهرست می‌شود، همراه با اینکه چه کسی آن را وصل کرده، چه کاری می‌تواند بکند و آخرین بار کی استفاده شده است. شما کلاینت‌هایی را که خودتان وصل کرده‌اید می‌بینید؛ مالکان پروژه و مدیران پروژه کلاینت‌های همه را می‌بینند.

برای خارج کردن یک کلاینت از حساب، روی **قطع اتصال** کلیک کنید. کلاینت بی‌درنگ از کار می‌افتد.

کلاینت تا زمانی که استفاده شود متصل می‌ماند. کلاینتی که ۳۰ روز استفاده نشده باشد باید دوباره وارد شود.

### کنترل اینکه چه کسی می‌تواند کلاینت وصل کند

به‌طور پیش‌فرض هر عضو پروژه می‌تواند یک کلاینت MCP وصل کند. برای اینکه اعضای یک تیم نتوانند چنین کنند، صفحهٔ **دسترسی‌ها** را در آن تیم باز کنید، **تنظیمات بیشتر** را در پایین صفحه باز کنید و دسترسی **Authorize MCP Client** را زیر **مسدود کردن دسترسی‌ها** اضافه کنید. کلاینت‌هایی که آن اعضا از قبل وصل کرده‌اند، بی‌درنگ از کار می‌افتند.

اگر پروژه ورود یکپارچه (SSO) را الزامی کرده است، پیش از اینکه به کلاینتی مجوز بدهید، در مرورگر خود با SSO وارد پروژه شوید. اتصال کلاینت تا زمانی دوام دارد که آن ورود با SSO برقرار است؛ وقتی منقضی شود، یا ارائه‌دهندهٔ SSO که با آن وارد شده‌اید خاموش یا حذف شود، کلاینت را دوباره وصل کنید.

در OneUptime Cloud، اتصال یک کلاینت MCP در همان طرح‌هایی در دسترس است که کلیدهای API (Growth و بالاتر).

در Enterprise Edition، هر تغییری که یک کلاینت متصل انجام دهد، به نام شخصی که آن را وصل کرده و همراه با نام کلاینت، در گزارش ممیزی ثبت می‌شود. تغییراتی که با یک کلید API انجام شوند، نام کلید را نشان می‌دهند.

## گرفتن کلید API

برای عاملی که بدون حضور کسی اجرا می‌شود، مانند یک کار زمان‌بندی‌شده یا یک خط لولهٔ CI، که کسی آنجا نیست تا وارد شود، از کلید API استفاده کنید.

:::steps
### کلید را بسازید

به **تنظیمات پروژه** > **پیشرفته** > **کلیدهای API** بروید و روی **ساخت کلید API** کلیک کنید. نامی مانند "MCP Server" به آن بدهید.

### کارهای مجاز آن را انتخاب کنید

در **دسترسی**، برای عاملی که فقط می‌خواند **بیننده** را انتخاب کنید و برای عاملی که ساخت، به‌روزرسانی و حذف هم انجام می‌دهد **مدیر پروژه** را (ببینید [دسترسی‌های کلید API](#دسترسیهای-کلید-api)).

### کلید را کپی کنید

روی **ساخت کلید API** کلیک کنید. OneUptime کلید را یک بار نشان می‌دهد، در کادر گفتگوی **کلید API خود را کپی کنید**: پیش از زدن **انجام شد** آن را کپی کنید.
:::

کلیدهای API به یک پروژه تعلق دارند: سرور MCP پروژه را از روی کلید تشخیص می‌دهد، بنابراین ابزارهای ساخت هرگز به آرگومان `projectId` نیاز ندارند.

> [!WARNING]
> هرگز کلید اصلی را به یک عامل هوش مصنوعی ندهید. کلید API اصلی OneUptime هم در این سرآیند پذیرفته می‌شود و دسترسی مدیر به کل نمونه می‌دهد. همیشه از کلید API یک پروژه با کمترین دسترسی‌ای که عامل نیاز دارد استفاده کنید: برای همهٔ ابزارهای `get_`، `list_` و `count_` یک کلید فقط خواندنی کافی است.

## اتصال با کلید API

کلید را در سرآیند `x-api-key` بفرستید. از درخواستی که کلید API دارد هرگز خواسته نمی‌شود وارد شود. در یک نمونهٔ خودمیزبان، به‌جای `oneuptime.com` از دامنهٔ خودتان استفاده کنید.

:::tabs
@tab Claude Code
```bash
claude mcp add --transport http oneuptime https://oneuptime.com/mcp --header "x-api-key: your-api-key-here"
```
@tab Claude Desktop
این را به `claude_desktop_config.json` اضافه کنید، که در macOS در `~/Library/Application Support/Claude/`، در Windows در `%APPDATA%\Claude\` و در Linux در `~/.config/Claude/` است:
```json
{
  "mcpServers": {
    "oneuptime": {
      "transport": "streamable-http",
      "url": "https://oneuptime.com/mcp",
      "headers": {
        "x-api-key": "your-api-key-here"
      }
    }
  }
}
```
@tab VS Code
متغیر ورودی با `"password": true` هنگام راه‌اندازی سرور کلید را می‌پرسد، به‌جای اینکه آن را به‌صورت متن ساده نگه دارد:
```json
{
  "servers": {
    "oneuptime": {
      "type": "http",
      "url": "https://oneuptime.com/mcp",
      "headers": {
        "x-api-key": "${input:oneuptime-api-key}"
      }
    }
  },
  "inputs": [
    {
      "type": "promptString",
      "id": "oneuptime-api-key",
      "description": "OneUptime API Key",
      "password": true
    }
  ]
}
```
@tab Cursor
```json
{
  "mcpServers": {
    "oneuptime": {
      "url": "https://oneuptime.com/mcp",
      "headers": {
        "x-api-key": "your-api-key-here"
      }
    }
  }
}
```
@tab ChatGPT
```json
{
  "url": "https://oneuptime.com/mcp",
  "headers": {
    "x-api-key": "your-api-key-here"
  }
}
```
@tab Codex CLI
```bash
codex mcp add oneuptime --url https://oneuptime.com/mcp --header "x-api-key: your-api-key-here"
```
@tab Windsurf
```json
{
  "mcpServers": {
    "oneuptime": {
      "serverUrl": "https://oneuptime.com/mcp",
      "headers": {
        "x-api-key": "your-api-key-here"
      }
    }
  }
}
```
:::

## VS Code همراه با GitHub Copilot

VS Code 1.99 و نسخه‌های بعدی، در GitHub Copilot Chat به‌طور بومی از سرورهای MCP پشتیبانی می‌کنند.

:::steps
### آنچه لازم دارید را بررسی کنید

VS Code 1.99 یا بالاتر، با افزونهٔ GitHub Copilot نصب‌شده و واردشده، و GitHub Copilot Chat روشن.

### پیکربندی MCP را باز کنید

`Ctrl+Shift+P` (در macOS `Cmd+Shift+P`) را بزنید، "MCP: Open User Configuration" را تایپ کنید و Enter را بزنید. فایل `mcp.json` باز یا ساخته می‌شود. برای فقط یک فضای کاری، به‌جای آن `.vscode/mcp.json` را در آن بسازید.

### OneUptime را اضافه کنید

پیکربندی VS Code بالا را بچسبانید: آنکه بدون کلید است برای ورود، یا آنکه کلید API دارد.

### سرور را راه بیندازید

`Ctrl+Shift+P` (در macOS `Cmd+Shift+P`) را بزنید، "MCP: List Servers" را تایپ کنید و برای راه‌اندازی، **oneuptime** را انتخاب کنید. VS Code بار اول می‌پرسد که آیا به سرور اعتماد دارید، سپس از شما می‌خواهد وارد شوید یا کلید API خود را وارد کنید.

### از Copilot بپرسید

GitHub Copilot Chat را در حالت عامل باز کنید و برای نمونه بپرسید: «چه مانیتورهایی در OneUptime دارم؟»، «حادثه‌های اخیر را نشانم بده» یا «یک مانیتور جدید برای https://example.com بساز».
:::

## احراز هویت

سرور MCP به سه شکل کار می‌کند.

### ابزارهای عمومی (بدون نیاز به احراز هویت)

بدون کلید API یا ورود، یک کلاینت می‌تواند از ابزارهای عمومی استفاده کند:

- **`oneuptime_help`**: راهنما و توضیح دربارهٔ ابزارهای MCP در OneUptime
- **`oneuptime_list_resources`**: منابع و کارهایی که با هر کدام می‌توانید بکنید
- **`oneuptime_describe_resource`**: فیلدهای یک منبع و روش فیلتر، مرتب‌سازی و انتخاب بر اساس آن‌ها
- **`search_docs`**: جست‌وجو در مستندات داخلی OneUptime
- **`read_docs`**: خواندن متن کامل یک صفحه مستندات به قالب Markdown
- **`get_public_status_page_overview`**: نمای کلی یک صفحهٔ وضعیت عمومی
- **`get_public_status_page_incidents`**: حادثه‌های یک صفحهٔ وضعیت عمومی
- **`get_public_status_page_scheduled_maintenance`**: رویدادهای تعمیر و نگهداری آن
- **`get_public_status_page_announcements`**: اطلاعیه‌های آن

ابزارهای صفحهٔ وضعیت عمومی شناسهٔ صفحهٔ وضعیت (یک UUID) یا نام دامنهٔ آن را می‌گیرند. برای استفادهٔ تنها از این‌ها، فقط با نشانی و بدون هیچ اعتبارنامه‌ای وصل شوید:

```json
{
  "mcpServers": {
    "oneuptime": {
      "transport": "streamable-http",
      "url": "https://oneuptime.com/mcp"
    }
  }
}
```

مالکان یک صفحهٔ وضعیت می‌توانند دسترسی MCP را برای آن صفحه خاموش کنند: در صفحهٔ وضعیت، **اشتراک‌گذاری و گزارش‌ها** را در بخش **پیشرفته** منوی کناری آن باز کنید، زبانهٔ **MCP** را باز کنید و **فعال کردن سرور MCP** را خاموش کنید. کلید به‌محض تغییر ذخیره می‌شود. دسترسی MCP به‌طور پیش‌فرض روشن است. تا وقتی خاموش است، چهار ابزار `get_public_status_page_*` برای آن صفحهٔ وضعیت خطا برمی‌گردانند؛ وب‌سایت صفحهٔ وضعیت، خوراک RSS آن و JSON API عمومی آن تأثیری نمی‌پذیرند، و ابزارهای صفحهٔ وضعیت که به ورود نیاز دارند (`get_status_page`، `list_status_pages` و مانند آن‌ها) برای پروژهٔ خود آن صفحه همچنان کار می‌کنند.

### ورود (OAuth 2.1)

همهٔ ابزارهای دیگر باید بدانند چه کسی فراخوانی می‌کند. کلاینتی که هیچ اعتبارنامه‌ای نفرستد و یکی از آن‌ها را فراخوانی کند، `401 Unauthorized` را همراه با سرآیند `WWW-Authenticate` دریافت می‌کند که به فرادادهٔ منبع محافظت‌شدهٔ سرور اشاره دارد. این همان نشانه‌ای است که کلاینت MCP با آن شما را به ورود می‌برد؛ `initialize`، `tools/list` و ابزارهای عمومی هرگز آن را نمی‌خواهند.

سرور [مشخصات مجوزدهی MCP](https://modelcontextprotocol.io/specification/latest/basic/authorization) را پیاده‌سازی می‌کند:

- **جریان**: کد مجوز OAuth 2.1 همراه با PKCE (فقط `S256`). توکن‌های دسترسی به‌صورت `Authorization: Bearer` فرستاده می‌شوند.
- **کشف**: فرادادهٔ منبع محافظت‌شده (RFC 9728) و فرادادهٔ سرور مجوزدهی (RFC 8414). صادرکننده و منبع هر دو `https://<host>/mcp` هستند.
- **هویت کلاینت**: یک Client ID Metadata Document (شناسهٔ کلاینت یک نشانی `https` است که سرور آن را می‌خواند)، یا ثبت پویای کلاینت (RFC 7591). لازم نیست هیچ کلاینتی را یک مدیر ثبت کند.
- **دامنه‌ها**: `mcp:read` برای ابزارهای `get_`، `list_` و `count_`؛ `mcp:write` هر ابزاری را که چیزی را تغییر می‌دهد اضافه می‌کند و `mcp:read` را هم در بر دارد. توکن فقط خواندنی که یک ابزار نوشتن را فراخوانی کند، `403` را همراه با `error="insufficient_scope"` می‌گیرد.
- **طول عمر توکن‌ها**: توکن دسترسی یک ساعت اعتبار دارد. توکن تازه‌سازی ۳۰ روز اعتبار دارد و هر بار که استفاده شود جایگزین می‌شود؛ استفاده از توکن تازه‌سازی‌ای که پیش‌تر جایگزین شده، اتصال را پایان می‌دهد.
- **نشانگرهای منبع** (RFC 8707): توکن برای `https://<host>/mcp` صادر می‌شود و هیچ جای دیگری پذیرفته نمی‌شود.
- **ابطال** (RFC 7009): ابطال هر یک از دو توکن اتصال را پایان می‌دهد.

### کلید API

عاملی که بدون حضور کسی اجرا می‌شود، کلید API در OneUptime را در یکی از این سرآیندها می‌فرستد:

- `x-api-key`: کلید API شما در OneUptime
- `Authorization`: یک توکن bearer با کلید API شما (برای نمونه `Bearer your-api-key-here`)

طرح `Bearer` به بزرگی و کوچکی حروف حساس نیست. از درخواستی که کلید API دارد هرگز خواسته نمی‌شود وارد شود.

در OneUptime Cloud، کلیدهای API فقط تا زمانی کار می‌کنند که پروژه روی **Growth** یا بالاتر باشد. پایین‌تر از آن، هر ابزاری که به کلید نیاز دارد با `402` و پیامی که طرح را نام می‌برد پاسخ می‌دهد، و به عامل گفته می‌شود دوباره تلاش نکند. چیزی حذف نمی‌شود: وقتی پروژه به Growth برگردد، کلید همان‌طور که هست دوباره کار می‌کند و چیزی برای اتصال دوباره نیست. کلاینتی که با ورود وصل شده، به‌عنوان یک شخص عمل می‌کند و همچنان کار می‌کند ([کلیدهای API و SCIM پایین‌تر از طرحشان](/docs/api-reference/api-reference#کلیدهای-api-و-scim-پایینتر-از-طرحشان)).

## نقاط پایانی در دسترس

| نقطهٔ پایانی | روش | توضیح |
| --- | --- | --- |
| `/mcp` | POST | درخواست‌های JSON-RPC برای فراخوانی ابزارها و دیگر عملیات |
| `/mcp` | GET | بدون سرآیند `Accept` از نوع SSE: توضیح کوتاهی از سرور به‌صورت JSON. با آن: `405`، چون سرور بی‌حالت هیچ جریان SSE مستقلی ارائه نمی‌کند (کلاینت‌هایی که از مشخصات پیروی می‌کنند بدون آن ادامه می‌دهند) |
| `/mcp` | DELETE | کاری نمی‌کند: سرور بی‌حالت است، پس نشستی برای پایان دادن وجود ندارد |
| `/mcp/health` | GET | بررسی سلامت |
| `/mcp/tools` | GET | فهرست ابزارها، به‌صورت REST ساده |

کلاینت‌های MCP که وارد می‌شوند، از نقاط پایانی OAuth زیر هم استفاده می‌کنند. کلاینت آن‌ها را خودش پیدا می‌کند؛ این فهرست برای کسانی است که کلاینت می‌نویسند یا یک پراکسی راه می‌اندازند.

| نقطهٔ پایانی | روش | توضیح |
| --- | --- | --- |
| `/mcp/.well-known/oauth-protected-resource` | GET | فرادادهٔ منبع محافظت‌شده (RFC 9728). همچنین در `/.well-known/oauth-protected-resource/mcp` |
| `/.well-known/oauth-authorization-server/mcp` | GET | فرادادهٔ سرور مجوزدهی (RFC 8414). همچنین در `/mcp/.well-known/oauth-authorization-server` |
| `/mcp/oauth/authorize` | GET | نقطهٔ پایانی مجوزدهی: جایی که کلاینت مرورگر شما را برای ورود به آن می‌فرستد |
| `/mcp/oauth/token` | POST | نقطهٔ پایانی توکن: یک کد مجوز یا یک توکن تازه‌سازی را مبادله می‌کند |
| `/mcp/oauth/register` | POST | ثبت پویای کلاینت (RFC 7591) |
| `/mcp/oauth/revoke` | POST | ابطال توکن (RFC 7009) |

برای بررسی اینکه سرور در حال اجراست، و برای فهرست کردن ابزارهای آن:

```bash
curl https://oneuptime.com/mcp/health
curl https://oneuptime.com/mcp/tools
```

## Tools not available yet

This server does not offer the following tools of OneUptime's MCP server yet. They are not listed, and a client that calls one by name is told that nothing was done and which issue tracks what the tool waits on.

- **Setting things up**: `apply_setup_health_fix`, `set_up_paging`, `add_to_on_call_policy`, `invite_people`, `set_how_to_reach_me`, `add_monitors_to_status_page`, `who_is_told`, whose Ask AI setup actions are not ported yet ([issue 15674](https://github.com/OneUptime/oneuptime/issues/15674))
- **Data Security**: `query_data_security_proposals`, `draft_data_security_rule`, `scrub_data_security_finding`, `judge_data_security_finding`, `change_data_security_issue`, `set_data_store_owners`, `save_data_security_rule`, `respond_on_data_store`, `fix_data_security_issue_with_ai`, `decide_data_security_proposal`, whose Ask AI Data Security actions are not ported yet ([issue 14516](https://github.com/OneUptime/oneuptime/issues/14516))

Every other tool this page names works.

## ابزارهای پاسخ به حادثه

افزون بر ابزارهای هر نوع رکورد، سرور ابزارهایی دارد که برای پاسخ به حادثه‌ها و هشدارها ساخته شده‌اند:

- **`acknowledge_incident`** / **`resolve_incident`**: یک حادثه را به وضعیت Acknowledged یا Resolved پروژه می‌برد، همان‌طور که دکمهٔ داشبورد این کار را می‌کند
- **`acknowledge_alert`** / **`resolve_alert`**: همین کار برای هشدارها
- **`add_incident_note`**: یادداشتی را با `visibility: "internal"` (فقط کسانی که حادثه را می‌بینند، پیش‌فرض) یا `visibility: "public"` (منتشرشده در صفحهٔ وضعیت) به یک حادثه می‌افزاید. از Markdown پشتیبانی می‌کند
- **`add_alert_note`**: یک یادداشت داخلی به یک هشدار می‌افزاید

یک چرخهٔ معمول: `list_incidents`، سپس `acknowledge_incident`، سپس بررسی با `list_logs`، سپس `add_incident_note` (عمومی) و در پایان `resolve_incident`.

ابزار **`oneuptime_whoami`** پروژه‌ای را که اعتبارنامهٔ شما به آن تعلق دارد (شناسه و نام آن) برمی‌گرداند. برای کلاینتی که وارد شده، همچنین می‌گوید به نام چه کسی وارد شده و آیا می‌تواند تغییری بدهد. این فراخوانی نخست خوبی است تا عامل جای خود را پیدا کند، و چون ابزارهای ساخت `projectId` را از اعتبارنامه می‌گیرند، عامل هرگز لازم نیست شناسهٔ پروژه را بفرستد.

ابزار **`get_setup_health`** بررسی می‌کند چه مواردی در پروژه نادرست پیکربندی شده‌اند یا کم هستند (پایشگرهای بدون سیاست آنکال، روش‌های اعلان تأییدنشده، پراب‌های قطع‌شده، صفحات وضعیت بدون پایشگر) و راه‌حل پیشنهادی هر مورد را برمی‌گرداند. هیچ تغییری ایجاد نمی‌کند. It answers a client that signed in, as the Setup health page answers a member of the project, and refuses an API key.

ابزار **`oneuptime_call_read_tool`** هر ابزار فقط‌خواندنی پروژه را که از طریق `oneuptime_list_resources` پیدا شود — مانند `list_security_events`، `get_runbook` یا `get_data_table_lineage` — اجرا می‌کند، حتی زمانی که مستقیماً در مجموعه پیش‌فرض `core` فهرست نشده باشد. پارامتر `tool` و یک شیء اختیاری `arguments` را ارسال کنید. هیچ تغییری ایجاد نمی‌کند و ابزارهای نوشتاری را رد می‌کند؛ برای فراخوانی ابزارهای نوشتاری خارج از `core` با `?toolsets=all` یا مجموعه ابزار دامنه مربوطه متصل شوید.

ابزار **`get_data_table_freshness`** پیش از آن‌که عاملی از داده‌های جدولی که Data Observability پایش می‌کند استفاده کند، به او می‌گوید آن جدول تازه است یا نه: تازه یا دیرکرد بر پایهٔ ریتم خود جدول، آخرین زمان تغییرش، هشدارهای باز آن، و این‌که آخرین اجرای هر پایپ‌لاینی که آن را می‌نویسد چگونه پیش رفت. `table` را به‌صورت `schema.table`، فقط نام جدول یا شناسهٔ آن بدهید. این ابزار چیزی را تغییر نمی‌دهد.

ابزار **`get_data_table_lineage`** پیش از آن‌که عاملی جدولی را که Data Observability پایش می‌کند تغییر دهد یا به داده‌هایش اعتماد کند، به او می‌گوید آن جدول از چه ساخته می‌شود و چه چیزی از آن ساخته می‌شود: جدول‌های بالادست و پایین‌دستی که دیر شده‌اند، حذف شده‌اند، هشدار باز دارند یا پایپ‌لاینشان در آخرین اجرا ناموفق بوده است، نزدیک‌ترین‌ها نخست، هر کدام با این‌که چند گام فاصله دارد، سپس بقیه، پایپ‌لاین‌هایی که منابع آن را از بیرون بارگذاری می‌کنند و داشبوردهای BI که بر پایهٔ آن ساخته شده‌اند. این ابزار سه گام در هر سو پیش می‌رود، یا با `depth` تا پنج گام. `table` را همان‌طور بدهید که به `get_data_table_freshness` می‌دهید. این ابزار چیزی را تغییر نمی‌دهد.

ابزار **`oneuptime_move_in_list`** یک ردیف از یک فهرست مرتب، مانند شدت حادثه، وضعیت حادثه یا وضعیت مانیتور، را به جای ردیفی دیگر می‌برد، همان‌طور که کشیدنش در داشبورد این کار را می‌کند: ردیف‌های میان آن دو یک جا جابه‌جا می‌شوند، و پاسخش هر ردیفی است که شماره‌اش عوض شده است. `resource` (مانند `Incident Severity`)، `id` ردیف و `placeOfId`، یعنی شناسهٔ ردیفی که جای آن را می‌گیرد، را بدهید. نوشتن شمارهٔ یک ردیف با ابزار `update_` آن فقط همان ردیف را جا می‌دهد، کنار هر ردیفی که آن شماره را از پیش دارد.

## Tools for investigating

These tools find out what happened in your project, from its telemetry, its infrastructure, its incidents and alerts, its monitors and SLOs, and the people who were paged. They change nothing, so a read-only connection can use them too:

- **`lookup_context`**: the project's services, its metric names and the attributes its telemetry carries, so the other tools are called with exact names
- **`search_logs`** / **`log_histogram`**: the log lines that match, and how many there are of each severity over time
- **`get_trace`** / **`query_traces`**: one trace's spans as a tree, and how long operations take and how often they fail
- **`query_metrics`**: a metric over time, as one number or as one series for each value of an attribute
- **`baseline_anomaly`**: whether a metric is normal for this hour of the week, judged by its earlier weeks
- **`top_exceptions`**: the open exceptions seen most, when each was first and last seen, and where in the code it happened
- **`get_profile_hotspots`** / **`compare_profiles`** / **`get_profile_function`**: where a profiled service spends its CPU time or memory, what took more of it after a change, and one function's part of it
- **`recent_changes`**: deploys, changes in connected cloud accounts, new exceptions, monitors that went down or up, and maintenance, in one list, the newest first
- **`get_change_details`**: one change from `recent_changes`, by its `changeId`: its service, version, commit and environment, and for a deploy whose commit is in a repository connected to OneUptime on GitHub, GitLab, Forgejo or Gitea that you can read, the commits it shipped since the service's previous deploy, with their pull or merge requests and the files they touched
- **`query_feature_flag_impact`**: whether a variant of a feature flag your telemetry names (OpenTelemetry `feature_flag.*`) did worse than the flag's baseline: its span error rate, p99 latency, exceptions per span and RUM sessions with an error, the regressions first
- **`find_code_for_exception`**: for an exception from `top_exceptions`, the repository connected to OneUptime its code is in and the files and lines its stack trace names, each with whether `read_code_file` opens it
- **`search_code`** / **`read_code_file`**: the file paths of a repository connected to OneUptime that match a part of their name, and a file's lines, numbered, on its main branch, another branch or a commit, with values that look like secrets or personal data hidden
- **`query_incidents`** / **`query_alerts`**: the open ones, or the latest, with their state, severity and owners; or one of them in full, by its ID
- **`search_incidents`** / **`search_alerts`**: past ones that say what happened, in any words, the closest first
- **`get_incident_timeline`** / **`get_alert_timeline`**: what was done about one of them, when and by whom: its state changes, notes and feed
- **`get_ai_investigation`**: what OneUptime AI's investigation of one of them found: the root cause analysis it posted to the timeline, how its latest runs went, or why none has run yet
- **`query_monitors`**: the monitors with their status, what is broken first, or one of them with its owners and when its status last changed
- **`query_slos`**: the SLOs with how they did at their last evaluation, or one of them with its rules and its error budget policy
- **`query_on_call_policies`** / **`get_on_call_status`** / **`query_on_call_pages`**: whom each on-call policy pages, who is on call now, and the pages that were sent and who acknowledged them. Who was notified is each person's own to read, so signed in you see whether you were, and an API key is refused `query_on_call_pages`
- **`query_runbooks`**: the runbooks, or one of them with what each step does and how its latest runs went
- **`query_rum_applications`** / **`query_rum_web_vitals`**: the applications people use and whether data comes from each, and how quickly the pages of one show, against the time before
- **`query_ai_insights`**: the early warnings OneUptime AI found in the telemetry (new or spiking exceptions, error-log spikes, slower traces, drifting metrics), the latest first, with how each was triaged; or one of them with its evidence
- **`list_ai_insights`**: the same insights as the closed-loop toolset lists them: by severity, type and verdict too, with the AI runs that triaged and fixed each and a link to each, or one of them with its evidence
- **`list_auto_remediation_suggestions`**: the fixes OneUptime AI proposed for the incidents and alerts you can see, the latest first: each with its runbook or command plan, why AI proposed it, whether it ran and whether the fix held. By incident, alert, status or verification
- **`list_code_tasks`**: what people and OneUptime asked AI to do in the code of the repositories you can read, the latest first, as **Code** lists it: each request's state, its latest reply, its pull request and the lines it changed. In one repository, by state, title or number, or the pull requests' production reviews
- **`get_ai_outcomes`**: what OneUptime AI's work came to over the last twelve weeks, as **AI** > **Results** shows it: the pages it kept from waking people, the fixes production verified, the root causes people confirmed, what it did for Data Security and the leaks caught before they merged, week by week. With `part` and `outcome`, the records one of those numbers counts
- **`query_telemetry_resources`** / **`query_resource_telemetry`**: the infrastructure the project watches (hosts, clusters, Docker and Podman hosts, virtualization and storage, databases, network devices, serverless functions, IoT fleets and cloud resources) and when each was last seen, and one resource's metrics, log volume or operations
- **`query_containers`**: the containers of a Docker or Podman host: those that stopped reporting first, then the ones that use the most CPU or memory, or restart most
- **`search_security_events`** / **`security_event_summary`**: what was done, by whom and to what, and how many events there were of each class and severity. These two name addresses and people, which every other tool's answer leaves out

A tool reads what the API key or the person signed in may read in the dashboard, and nothing more. Its answer leaves out secrets, and personal data but for the security events', and links to the dashboard page that shows the same. To list them all, connect with `?toolsets=sre`.

The **`confirm_or_dismiss_insight`** tool does what the **Confirm** and **Dismiss** buttons of an insight do: `verdict: "Confirmed"` says the finding was worth raising, and `verdict: "Dismissed"` says it was not and closes the insight. Confirming a dismissed insight opens it again. Your answers tell OneUptime which of its findings help. It changes the insight, so a read-only connection cannot use it; to list it, connect with `?toolsets=closed-loop`.

The **`start_code_task`** tool asks AI to work in a repository, as the request box in **Code** does: `message` says what to investigate or fix, and an `incidentId`, `alertId` or `aiInsightId` gives it what you are looking at. It is held to what asking in **Code** is held to: the project's plan, permission to edit the repository, AI switched on in the project, the repository's connection, an LLM provider, the day's limits and a Runner online. The task starts from the repository's main branch, or from `baseBranch`, and opens a pull request when it changes code; `list_code_tasks` shows how it goes. It starts work, so a read-only connection cannot use it; to list it, connect with `?toolsets=closed-loop`.

The **`watch_pull_request_in_production`** tool asks OneUptime to follow a pull request it did not open, a person's or another agent's, through its merge and deploy to a production verdict: `pullRequestUrl`, or `codeRepositoryId` and `pullRequestNumber`, names it, and `checkType` says what production must show, such as an exception that stops or a span that gets faster. The **`get_pull_request_production_verdict`** tool reads where a followed pull request stands: not started, waiting for its deploy, watching, verified, regressed or unverifiable, with what was deployed and when. Watching a pull request changes what OneUptime follows, so a read-only connection can only read verdicts.

The **`trigger_runbook`** tool starts a run of a runbook, as **Run** on its page does: `runbookId` names it, an `incidentId`, `alertId` or `scheduledMaintenanceId` links the run to what it is about, and `inputs` gives its steps their values. It is held to what starting a run in the dashboard is held to: permission to run runbooks, a grant whose labels reach the runbook, an incident, alert or maintenance event you can read, and for a private incident or alert, its owners. It starts work, so a read-only connection cannot use it; to list it, connect with `?toolsets=closed-loop` or `?toolsets=workflows`.

The **`trigger_workflow`** tool runs a workflow, as **Run Workflow** in its Builder does: `workflowId` names it, `data` gives its trigger what to run with, `isDryRun` runs it without the steps that change things, and `failOnUnresolvedReferences` stops it on a `{{...}}` reference that resolves to nothing. A workflow whose trigger acts on a record takes the record by its number, such as `INC-8`, or by its ID. It is held to what running a workflow in the dashboard is held to: permission to run workflows, a grant whose labels reach the workflow, and the permissions the workflow runs with. A workflow that is off runs only when a person starts it, as a test run, so an API key cannot start one. It starts work, so a read-only connection cannot use it; to list it, connect with `?toolsets=closed-loop` or `?toolsets=workflows`.

## ابزارهای راه‌اندازی

سرور کنش‌های راه‌اندازی پرسش از هوش مصنوعی را هم دارد، هر کدام با یک فراخوانی: آنچه راه‌اندازی می‌کنید، نه یک رکورد در هر بار. هر کدام همان رکوردهایی را می‌سازد که پرسش از هوش مصنوعی و راه‌اندازی‌های راهنما برای همان پاسخ‌ها می‌سازند، با همان بررسی‌ها:

- **`set_up_website_monitoring`**: یک مانیتور وب‌سایت یا API برای یک نشانی، که وقتی نشانی پاسخ ندهد یا با خطا پاسخ دهد، یک حادثه باز می‌کند. مال شماست، و نشانی‌ای که مانیتوری از پیش آن را بررسی می‌کند مانیتور دومی نمی‌گیرد
- **`set_up_service_monitor`**: یکی از مانیتورهایی که راه‌اندازی راهنمای تله‌متری برای سرویسی که تله‌متری می‌فرستد پیشنهاد می‌کند: برای درخواست‌های ناموفق، درخواست‌های کند، استثناهای مدیریت‌نشده یا جهش در لاگ‌های خطا. برای تیم شما یک هشدار باز می‌کند، و مانیتوری که سرویس از پیش دارد مانیتور دومی نمی‌گیرد
- **`set_up_paging`**: در پروژه‌ای که هنوز کسی را فرا نمی‌خواند، نخستین سیاست آنکال آن، که برای هر حادثه و هر هشدار تازه شما و افراد و تیم‌هایی را که نام می‌برید فرا می‌خواند
- **`add_to_on_call_policy`**: اعضا و تیم‌هایی که به سیاست آنکالی که پروژه دارد افزوده می‌شوند، در یکی از سطح‌های آن یا به‌عنوان سطحی تازه که وقتی کسی تأیید نکند آن‌ها را فرا می‌خواند. کسی که سطحی از پیش او را فرا می‌خواند دوباره افزوده نمی‌شود. کسی که دعوت شده و هنوز نپیوسته، با نشانی‌ای که به آن دعوت شده افزوده می‌شود و پس از پیوستن فراخوانده می‌شود. نشانی‌ای که دعوتی به پروژه ندارد افزوده نمی‌شود
- **`invite_people`**: افرادی که با ایمیل به پروژه دعوت می‌شوند. هر کدام ایمیل دعوتی به نام شما می‌گیرد، و نشانی‌ای که از پیش در پروژه است دوباره دعوت نمی‌شود. تنها پس از پیوستن فراخوانده می‌شوند، و `add_to_on_call_policy` می‌تواند پیش از آن با نشانی‌شان آن‌ها را به یک سیاست آنکال بیفزاید
- **`set_how_to_reach_me`**: اینکه فراخوانی‌ها چگونه به شما می‌رسند، مثلاً یک پیامک فوری و یک تماس پس از پنج دقیقه. تنظیمات راه‌های تماس با من شما را جایگزین می‌کند و فقط از روش‌هایی استفاده می‌کند که تأیید کرده‌اید. شماره‌ای برای پیامک یا تماس که یک مدیر برایتان افزوده است، اگر سرورتان پیش از آنکه تأییدش کنید به آن فراخوان بفرستد، اینجا تأییدشده به شمار می‌آید
- **`publish_status_page`**: یک صفحهٔ وضعیت عمومی که مانیتورهایی را که نام می‌برید نشان می‌دهد
- **`add_monitors_to_status_page`**: مانیتورهایی که روی صفحهٔ وضعیتی که پروژه دارد گذاشته می‌شوند
- **`who_is_told`**: وقتی مانیتوری از کار بیفتد به چه کسی خبر داده می‌شود، و چه چیزی مانع رسیدن به کسی می‌شود. چیزی را تغییر نمی‌دهد

این ابزارها به‌جای شما، که با OAuth وارد شده‌اید، عمل می‌کنند: کلید API پروژه نمی‌تواند از هشت ابزاری که چیزی می‌سازند استفاده کند. کلاینت شما پیش از هر کدام از شما می‌پرسد و پاسخش می‌گوید چه چیزی ساخته شد. آنچه کم است، مثل یک مجوز، یک نشانی یا جا در طرح، پیش از ساختن هر چیزی گفته می‌شود.

## ابزارهای امنیت داده

سرور [اقدام‌های امنیت دادهٔ پرسش از هوش مصنوعی](/docs/data-security/integrations#پرسش-از-هوش-مصنوعی) را هم دارد، هر کدام با یک فراخوانی. هر کدام پس از همان بررسی‌ها، به‌جای شما و با مجوزهای شما، دقیقاً همان تغییری را می‌دهد که دکمه‌اش در امنیت داده می‌دهد:

- **`query_data_security_proposals`**: آنچه OneUptime AI پیشنهاد داده و منتظر یک نفر است، پرخطرترها اول. با `which: "data-types"`، انواع داده‌ای که پیدا کرده و اسکن‌ها هنوز دنبالشان نمی‌گردند: نام، دسته و حساسیت هر کدام، اینکه چطور اثبات شده، و مخزن‌ها و فیلدهایی که در آن‌هاست، هرگز یک مقدار. چیزی را تغییر نمی‌دهد
- **`draft_data_security_rule`**: یک قاعدهٔ محل نگهداری داده، مالکیت یا برچسب که از یک جمله ساخته شده، مانند «دادهٔ شخصی اتحادیهٔ اروپا باید در اتحادیهٔ اروپا بماند»، همراه مخزن‌هایی که امروز با آن جورند. چیزی را تغییر نمی‌دهد
- **`scrub_data_security_finding`**: **پاک‌سازی** روی یک یافته در تله‌متری
- **`judge_data_security_finding`**: **تأیید**، یا **غیرحساس** با یک دلیل، و همین برای یافته‌های مشابه
- **`change_data_security_issue`**: **بازگشایی**، **تخصیص**، **پذیرش ریسک** یا **مسئله نیست**
- **`set_data_store_owners`**: مالکان یک مخزن، اضافه یا حذف‌شده
- **`save_data_security_rule`**: قاعده‌ای که `draft_data_security_rule` ساخته است
- **`respond_on_data_store`**: یک اقدام واکنشی از راه اتصال ابری مخزن، مانند **مسدود کردن دسترسی عمومی**
- **`fix_data_security_issue_with_ai`**: **رفع با هوش مصنوعی**، یک Pull Request که کسی بازبینی و ادغامش می‌کند
- **`decide_data_security_proposal`**: **تأیید** یا **پنهان کردن** برای یک پیشنهاد

پرسش از هوش مصنوعی پیش از برخی از این‌ها در هر حالتی از یک نفر می‌پرسد، روی کارتی که می‌گوید چه چیزی تغییر می‌کند، چه چیزی از کار می‌افتد و هزینه‌اش چیست: واکنش روی یک مخزن، **غیرحساس**، **پذیرش ریسک**، **مسئله نیست**، تغییر مالکان یک مخزن، ذخیرهٔ یک قاعده، تصمیم دربارهٔ یک پیشنهاد، پاک‌سازی‌ای که چیزی آن را می‌خواند، و **تأیید** در پروژه‌ای که برای یک مسئلهٔ بحرانی کسی را فرا می‌خواند. این سرور نمی‌تواند آن کارت را به شما نشان دهد، پس آن‌ها را رد می‌کند، می‌گوید چرا، و صفحه‌ای از OneUptime را نام می‌برد که تغییر را در آن می‌دهید. هیچ چیزی بدون آن اجرا نمی‌شود.

همین قاعده دربارهٔ ابزارهای ساخت، به‌روزرسانی و حذف هم برقرار است، چه برای کلاینتی که با OAuth وارد شده و چه برای یک کلید API، مجوزهایش هر چه باشد: عملیات نوشتنی که یکی از این تغییرها را بدهد، با همان عبارت‌ها رد می‌شود و پاسخ همان صفحه را نام می‌برد. ابزار `update_data_security_issue` فیلد `status` را به `Accepted` یا `Not an issue` تغییر نمی‌دهد، `update_data_store_finding` نه `isSuppressed` را روشن می‌کند و نه، جایی که یک مسئلهٔ بحرانی کسی را فرا می‌خواند، `isConfirmed` را، و `create_residency_rule` هیچ قاعده‌ای ذخیره نمی‌کند. این ابزارها همچنین دست به کاری نمی‌زنند که OneUptime AI، قواعدش هر چه بگویند، پیش از آن از یک نفر می‌پرسد: نوع داده‌ای که در `disabledDataTypeIds` خاموش شود، جایگاهی که در `scanExclusions` از اسکن‌های یک مخزن کنار گذاشته شود، یا گامی از یک پلی‌بوک امنیتی که بدون تأیید هیچ‌کس تهدیدی را مهار کند یا روی یک مخزن داده واکنش نشان دهد. و `update_label` نام برچسبی را که تولید را می‌گوید، مثل `Production` یا `env: prod`، به نامی که آن را نمی‌گوید تغییر نمی‌دهد، و `delete_label` هم چنین برچسبی را حذف نمی‌کند: چنین برچسبی منابع ابری‌ای را که روی آن‌هاست از زمان‌بندی‌های خارج از ساعات کاری و از قاعده‌های هوش مصنوعی که بدون پرسیدن اجرا می‌کنند دور نگه می‌دارد، و پاسخ رد، **تنظیمات پروژه** > **پایه** > **برچسب‌ها** را نام می‌برد، جایی که شما تغییر را انجام می‌دهید.

هر عملیات نوشتن دیگری مثل قبل انجام می‌شود: مسئله‌ای که دوباره باز می‌شود، به کسی تخصیص داده می‌شود یا برطرف می‌شود، یافته‌ای که دوباره حساس علامت می‌خورد، قاعده‌ای که نامش عوض می‌شود یا خاموش می‌شود، نوع داده‌ای که دوباره روشن می‌شود، هر برچسب دیگری که نامش عوض یا حذف می‌شود. ابزار `oneuptime_describe_resource` می‌گوید کدام عملیات نوشتن روی یک منبع رد می‌شود، و به عامل گفته می‌شود که هیچ‌کدام را دوباره امتحان نکند و از راه دیگری هم انجامش ندهد.

بقیه به‌جای شما و با ورود از راه OAuth اجرا می‌شوند: کلید API پروژه نمی‌تواند از آن‌ها استفاده کند و فقط از آن دو ابزاری استفاده می‌کند که چیزی را تغییر نمی‌دهند. روی سروری که خودتان میزبانی می‌کنید، `MCP_READ_ONLY=true` فقط ابزارهایی را نگه می‌دارد که چیزی را تغییر نمی‌دهند، و `MCP_ALLOW_DESTRUCTIVE=false` حذف مالکان یک مخزن را رد می‌کند، چون این کار آن‌ها را پاک می‌کند.

## جست‌وجوی تله‌متری

لاگ‌ها، متریک‌ها، ردیابی‌ها (spanها)، استثناها، لاگ‌های مانیتور و دیگر انواع تله‌متری به‌صورت ابزارهای فقط خواندنی `list_` و `count_` ارائه می‌شوند (`list_logs`، `list_metrics`، `list_spans`، `list_exception_instances`، `list_monitor_logs` و همتای `count_` هر کدام). تله‌متری از راه OpenTelemetry می‌رسد، پس ابزار ساختی وجود ندارد.

تله‌متری را همیشه با یک بازهٔ زمانی جست‌وجو کنید. یک فیلد پرس‌وجو یک مقدار، یا یک شیء عملگر می‌گیرد:

```json
{
  "query": {
    "time": { "_type": "GreaterThan", "value": "2026-07-04T00:00:00.000Z" }
  },
  "sort": { "time": "DESC" },
  "limit": 50
}
```

عملگرها عبارت‌اند از `EqualTo`، `NotEqual`، `IsNull`، `NotNull`، `EqualToOrNull`، `GreaterThan`، `LessThan`، `GreaterThanOrEqual`، `LessThanOrEqual`، `InBetween`، `Search` و `Includes`. مقدارهای مرتب‌سازی `"ASC"` یا `"DESC"` هستند.

ابزارهای `list_` و `count_` هر فیلدی را می‌پذیرند، و همین فهرست ابزارها را آن‌قدر کوچک نگه می‌دارد که یک کلاینت بتواند آن را یک‌جا بارگذاری کند. برای دیدن فیلدهای یک منبع، معنای هر کدام و عملگرهایی که می‌پذیرد، عامل `oneuptime_describe_resource` را با منبع یا یکی از ابزارهای آن، مانند `Incident` یا `list_incidents`، فراخوانی می‌کند.

ابزارهای دیگر `list_`، برای حادثه‌ها، مانیتورها و هر نوع دیگری از رکورد، همان‌طور مرتب می‌کنند که API می‌کند: یک فیلد یک جهت می‌گیرد، یا `{ "direction": "DESC", "nulls": "LAST" }` تا رکوردهای بی‌مقدار در آن در پایان بیایند، و رابطه با یک رکورد بر پایهٔ فیلدی از رکوردی که نام می‌برد مرتب می‌کند، مانند `{ "incidentSeverity": { "order": "ASC" } }`. `oneuptime_describe_resource` هر چنین رابطه‌ای را با `sort` نشان‌گذاری می‌کند و فیلدهایی را که بر پایه‌شان مرتب می‌کند زیر `sortBy` نام می‌برد.

## انتخاب فیلدها و صفحه‌بندی

ابزارهای `get_` و `list_` آرایهٔ اختیاری `select` از نام فیلدها را می‌گیرند. به‌طور پیش‌فرض همهٔ فیلدهای خواندنی برمی‌گردند جز فیلدهای سنگین (ستون‌های JSON، متن بسیار طولانی و HTML)، که باید در `select` خواسته شوند. وضعیت و شدت همراه با نامشان در کنار شناسه برمی‌گردند: `currentIncidentState` یک حادثه به صورت `{"_id": ..., "name": "Resolved", "isResolvedState": true}`، `incidentSeverity` آن همراه با `name`، وضعیت و شدت یک هشدار هم به همین شکل، و `currentMonitorStatus` یک مانیتور همراه با اینکه در حال کار است یا آفلاین. بنابراین عامل فقط با `list_incidents` می‌تواند بگوید کدام حادثه‌ها هنوز باز هستند و هر کدام چقدر شدید است.

ابزارهای فهرست با `limit` (به‌طور پیش‌فرض ۱۰ و حداکثر ۱۰۰) و `skip` صفحه‌بندی می‌کنند، و هر پاسخ فهرست دقیقاً می‌گوید چه چیزی برگردانده است:

```json
{
  "returnedCount": 10,
  "totalCount": 42,
  "skip": 0,
  "limit": 10,
  "hasMore": true,
  "data": ["..."]
}
```

## نمونه‌های استفاده

### پرسش‌های روزمره

```text
"What's the current status of all my monitors?"
"Show me incidents from the last 24 hours"
"List the teams in this project"
"Show me our on-call policies"
```

### مانیتورها و حادثه‌ها

```text
"Create a new website monitor for https://example.com that checks every 5 minutes"
"Set up an API monitor for https://api.example.com/health with a 30-second timeout"
"Disable the monitor for staging.example.com while we're doing maintenance"
"Create a high-priority incident for the database outage affecting user authentication"
"Add a note to incident #123 saying 'Database connection restored, monitoring for stability'"
"Mark incident #456 as resolved"
```

### صفحه‌های وضعیت

```text
"Update our status page to show 'Investigating Payment Issues' for the payment service"
"Create a status page announcement about scheduled maintenance this weekend"
```

### پرسش از صفحه‌های وضعیت عمومی (بدون نیاز به کلید API)

این‌ها بدون اعتبارنامه و تنها با ابزارهای صفحهٔ وضعیت عمومی کار می‌کنند:

```text
"What's the current status of status.example.com?"
"Show me recent incidents from the OneUptime status page"
"Are there any maintenance events on status.acme.com?"
"Get the latest announcements from my public status page with ID abc123-..."
```

### چند گام با هم

```text
"Create a scheduled maintenance window for Saturday 2-4 AM, disable all monitors for api.example.com during that time, and update the status page"
"Show me all monitors that have been down in the last hour, create incidents for any that don't already have one"
```

## دسترسی‌های کلید API

| کاری که عامل انجام می‌دهد | آنچه در **دسترسی** انتخاب می‌کنید |
| --- | --- |
| فقط می‌خواند | **بیننده**، یا افزودن دسترسی‌های خواندن در صفحهٔ کلید |
| ساخت، به‌روزرسانی و حذف هم انجام می‌دهد | **مدیر پروژه**، یا افزودن نقش مدیر پروژه در صفحهٔ کلید |

به هر کلید کمترین دسترسی‌ای را که نیاز دارد بدهید، کلیدها را مرتب بچرخانید، برای هر محیط کلید جداگانه‌ای نگه دارید و کارهایی را که هر کلید در OneUptime انجام می‌دهد زیر نظر بگیرید.

## پیکربندی خودمیزبان

ورود در یک نمونهٔ خودمیزبان بدون هیچ تنظیمی کار می‌کند. دو تنظیم آن را تغییر می‌دهند:

| متغیر محیطی | مقدار Helm | کاری که می‌کند |
| --- | --- | --- |
| `DISABLE_MCP_OAUTH` | `mcpOAuth.disabled` | با `true` ورود را خاموش می‌کند. نقاط پایانی OAuth دیگر ارائه نمی‌شوند و سرور MCP فقط کلیدهای API را می‌پذیرد. چیزی حذف نمی‌شود؛ وقتی دوباره روشن شود، کلاینت‌های متصل دوباره کار می‌کنند. |
| `DISABLE_MCP_OAUTH_CLIENT_ID_METADATA_DOCUMENTS` | `mcpOAuth.disableClientIdMetadataDocuments` | آن را در نمونه‌ای که به اینترنت دسترسی ندارد `true` کنید. یک کلاینت می‌تواند خود را با نشانی‌ای معرفی کند که OneUptime آن را می‌خواند؛ با این تنظیم، کلاینت‌ها به‌جای آن مستقیماً در نمونهٔ شما ثبت می‌شوند، که به هیچ درخواست خروجی نیاز ندارد. |

اگر پراکسی معکوس خودتان را جلوی OneUptime اجرا می‌کنید، `/.well-known/oauth-protected-resource` و `/.well-known/oauth-authorization-server` (و هر چه زیر آن‌هاست) را همراه با `/mcp` به OneUptime بفرستید. ingress همراه از پیش همین کار را می‌کند.

سرور هر نشانی OAuth را از تنظیمات `HOST` و `HTTP_PROTOCOL` می‌سازد، پس این‌ها باید با نشانی‌ای که افراد با آن به نمونهٔ شما می‌رسند یکی باشند.

## رفع اشکال

### مشکلات ورود

- **کلاینت هرگز از من نمی‌خواهد وارد شوم**: شاید کلاینت از مجوزدهی MCP پشتیبانی نکند، یا با یک سرآیند کلید API پیکربندی شده باشد که اولویت دارد. برای ورود به‌جای آن، سرآیند را بردارید.
- **پروژه‌ام در صفحهٔ مجوزدهی خاکستری است**: صفحه دلیل را کنار نام پروژه می‌گوید: طرح پروژه اتصال کلاینت‌های MCP را در بر ندارد، پروژه SSO را الزامی کرده و این مرورگر با SSO وارد آن نشده است، یا تیم شما از اتصال کلاینت‌ها منع شده است.
- **یک ابزار با "read-only" رد می‌شود**: کلاینت به‌صورت فقط خواندنی مجوز گرفته است. دوباره وصلش کنید و **خواندن و نوشتن** را انتخاب کنید.
- **کلاینت از کار افتاده است**: اتصالش قطع شده، ۳۰ روز استفاده نشده، شما از پروژه حذف شده‌اید، یا ورود با SSO پروژه منقضی شده یا ارائه‌دهندهٔ آن خاموش شده است. دوباره وصلش کنید.
- **خودمیزبان - کلاینت می‌گوید سرور مجوزدهی را پیدا نمی‌کند**: بررسی کنید که `HOST` و `HTTP_PROTOCOL` با نشانی عمومی شما یکی باشند و پراکسی شما مسیرهای `/.well-known/oauth-*` را بفرستد.

### خطاهای دسترسی

کلید API، یا برای کلاینتی که وارد شده حساب خود شما، به دسترسی‌های درست نیاز دارد: دسترسی خواندن برای فهرست کردن رکوردها، دسترسی نوشتن برای ساختن و به‌روزرسانی آن‌ها و دسترسی حذف برای پاک کردنشان.

### مشکلات اتصال

بررسی کنید که نشانی OneUptime درست و در دسترس باشد، کلید API معتبر باشد و نقطهٔ پایانی سلامت پاسخ بدهد (ببینید [نقاط پایانی در دسترس](#نقاط-پایانی-در-دسترس)).

### کلید API نامعتبر

- کلید API را در تنظیمات OneUptime خود بررسی کنید، بدون فاصله یا نویسهٔ اضافه
- بررسی کنید که کلید منقضی نشده باشد
- در OneUptime Cloud، پاسخ `402` که می‌گوید کلیدهای API به طرح Growth نیاز دارند یعنی پروژه پایین‌تر از آن است: پروژه را در **تنظیمات پروژه** > **صورت‌حساب و فاکتورها** > **صورت‌حساب** ارتقا دهید تا همان کلید دوباره کار کند

### خطاهای نشست

سرور MCP بی‌حالت است: نه شناسهٔ نشست صادر می‌کند و نه آن را دنبال می‌کند، بنابراین هر درخواست روی هر نسخهٔ تکراری کار می‌کند. کلاینتی که سرآیند `mcp-session-id` را از نسخهٔ قدیمی‌تر سرور می‌فرستد می‌تواند آن را کنار بگذارد؛ نادیده گرفته می‌شود. پیکربندی قدیمی کلاینت را که انتظار دارد سرور شناسهٔ نشست برگرداند به‌روزرسانی کنید.

## منابع در دسترس

| حوزه | رکوردهایی با ابزارهای ساخت، دریافت، فهرست، به‌روزرسانی، حذف و شمارش |
| --- | --- |
| مانیتورینگ | Monitor, Monitor Status, Monitor Status Event |
| حادثه‌ها | Incident, Incident State, Incident Severity, Incident State Timeline, Incident Public Note, Incident Internal Note, Incident Alert, Postmortem Action Item, Postmortem Comment, Postmortem Status, Postmortem Version |
| هشدارها | Alert, Alert State, Alert Severity, Alert State Timeline, Alert Internal Note |
| صفحه‌های وضعیت | Status Page, Status Page Announcement |
| تعمیر و نگهداری زمان‌بندی‌شده | Maintenance Event, Scheduled Maintenance State, Scheduled Maintenance State Timeline |
| تیم‌ها و آنکال | Team, On-Call Policy, On-Call Schedule |
| برچسب‌ها | Label |
| سرویس‌ها، SLOها و میزبان‌ها | Service, Service Level Objective, Host |
| گردش‌های کار و رانبوک‌ها | Workflow, Runbook |
| امنیت | Security Case, Security Case Evidence, Security Case Note, Security Case Priority, Security Case Status, Security Case Task, Security Detection, Security Playbook |
| امنیت داده | Data Store, Data Store Finding, Data Store Access Entry, Data Security Identity, Data Flow, Data Security Issue, Data Security Scan, Data Security Setting, Check Setting, Compliance Setting, Custom Data Type, Residency Rule |
| مشاهده‌پذیری داده | Data Asset, Data Check, Data Observability Setting, Data Pipeline, Data Product, Data Reconciliation, BI Tool, BI Dashboard, Warehouse Job |
| ابر | Cloud Budget, Cloud Cost Group, Cloud Cost Line Item, Cloud Cost Report, Cloud Cost View, Required Tag |

| حوزه | تله‌متری با ابزارهای فهرست و شمارش و بس |
| --- | --- |
| مشاهده‌پذیری | Log, Metric, Span, Exception Instance, Monitor Log |
| امنیت | Security Event, Threat Intel Indicator |
| تغییرات و هزینه | Change Event, Kubernetes Cost Allocation |

نام ابزارها به سبک snake case است: `create_incident`، `get_incident`، `list_incidents`، `update_incident`، `delete_incident` و `count_incidents`، یا برای تله‌متری `list_logs` و `count_spans`. `create_incident` و `create_alert` همچنین `ownerUsers` و `ownerTeams` را می‌گیرند: شناسه‌های کاربران و تیم‌هایی که از آغاز مالک رکوردند و از ایجاد آن باخبر می‌شوند.

## گام‌های بعدی

:::cards
- [پرسش از هوش مصنوعی](/docs/ai/ask-ai): به‌جای آن، درون OneUptime دربارهٔ پروژه‌تان بپرسید.
- [مرجع API در OneUptime](/docs/api-reference/api-reference): REST API پشت هر ابزار.
- [دسترسی‌ها](/docs/permissions/index): یک نقش، یک تیم یا یک کلید API چه کارهایی می‌تواند بکند.
:::
