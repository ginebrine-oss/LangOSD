# LangOSD · Етап 3 · Фікс 3.1

LangOSD показує поточну мову введення поверх вікна після зміни розкладки. Для щоденного запуску достатньо відкрити `C:\Users\user\Desktop\rust_dev\target\release\langosd.exe` у Провіднику. Повторний запуск відкриває налаштування. Для виходу виберіть **Exit** у меню іконки LangOSD в області сповіщень.

## 1. Запуск і меню трею

Перед першим запуском завершіть активну версію Етапу 2, якщо вона залишилася. Попередня версія не має трею й не використовує новий mutex. У Диспетчері завдань (**Ctrl + Shift + Esc** → **Відомості**) перевірте назву та розташування старої копії. Вихід з облікового запису також завершує фонові програми.

Для перевірок натисніть **Win + R**, введіть `powershell` і натисніть **Enter**. Звичайних прав достатньо. Виконуйте блоки в одному вікні PowerShell.

```powershell
Set-Location -LiteralPath 'C:\Users\user\Desktop\rust_dev'
$exe = 'C:\Users\user\Desktop\rust_dev\target\release\langosd.exe'
$osd = Start-Process -FilePath $exe -PassThru
Start-Sleep -Milliseconds 800
Get-Process -Id $osd.Id | Select-Object Id, ProcessName, Path
```

- У списку очікується процес `langosd`. Окрема консоль не з’являється.
- Знайдіть темну іконку з білим символом перекладу біля годинника. Якщо її приховано, розгорніть меню **∧**. Підказка має містити **LangOSD**.
- Клацніть іконку правою кнопкою. У меню є **Settings**, роздільник і **Exit**. Клік за межами меню закриває його.
- Відкрийте **Settings**. У верхньому рядку вікна має бути **LangOSD Settings**. Плашка **UK** залишається на екрані, доки налаштування відкриті.
- Закрийте вікно через **Esc**. Плашка зникне, іконка залишиться. Двічі клацніть іконку лівою кнопкою, щоб знову відкрити вікно.

## 2. Перевірка форми й живого прев’ю

У **Параметри Windows → Система → Дисплей** перевірте масштаб. За 150% він відповідає 144 DPI. Переконайтеся, що всі шість повзунків, їхні значення, два списки, прапорець і кнопка повністю видимі. Вікно має лише кнопку закриття. Для зміни теми шапки використовується режим програм Windows.

| Елемент | Перевірка |
|---|---|
| Position X | Перетягніть з 0% до 100%. Плашка має рухатися зліва направо в межах екрана. |
| Position Y | Перетягніть з 0% до 100%. Плашка не перекриває панель завдань. |
| Size | Перевірте 75%, 100% і 150%. Літери, плашка й відступи змінюються пропорційно. |
| Corner Radius | При 0% кути прямі, при 100% форма нагадує пігулку. |
| Opacity | Переведіть із 40% у 100%. Тло стає непрозорим. |
| Duration | Стрілками на клавіатурі змініть тривалість з 900 до 950 ms. Діапазон 300–3000 ms, крок 50 ms. Прев’ю залишається закріпленим. Час перевіряйте після закриття вікна. |
| Theme | Перемкніть **Dark → Light → System**. У режимі System плашка реагує на зміну режиму програм Windows без перезапуску. |
| Font | Виберіть **Consolas**, потім **Impact** або **Cascadia Mono**, якщо вони встановлені. Перевірте форму літер і відступи. |

Під час перетягування плашка має реагувати без відпускання миші. Ширина залежить від фактичного напису. Якщо **UK** у Consolas уміщується в базову ширину, рамка залишається тієї самої ширини. Для широкого напису DirectWrite додає до виміряної ширини два бічні відступи. Якщо плашка опинилася поверх форми, елементи під нею залишаються доступними для кліків.

Завершіть перетягування, закрийте вікно хрестиком і за бажанням перевірте збережений файл без редагування.

```powershell
Set-Location -LiteralPath 'C:\Users\user\Desktop\rust_dev'
Get-Content -LiteralPath (Join-Path $env:APPDATA 'LangOSD\config.toml') -Encoding UTF8
```

Файл автоматично створюється під час першого запуску. Зміни записуються після завершення переміщення повзунка, вибору зі списку, скидання або закриття за наявності незбережених змін. Порожнє чи відсутнє `font_family` відповідає **Default**. Використовується Segoe UI Variable Display або Segoe UI. Якщо сімейство недоступне, програма автоматично вибере стандартне.

## 3. Повторний запуск і скидання

Залиште запущеним перший екземпляр із розділу 1. Переконайтеся, що окремий `--preview` зараз закритий. Виконайте блок.

```powershell
Set-Location -LiteralPath 'C:\Users\user\Desktop\rust_dev'
$second = Start-Process -FilePath 'C:\Users\user\Desktop\rust_dev\target\release\langosd.exe' -PassThru
$second.WaitForExit()
$second.ExitCode
Get-Process -Name langosd | Select-Object Id, Path
```

Очікується код **0**, один фоновий процес із попереднім Id, одна іконка й відкрита форма. Запустіть файл ще раз із Провідника, коли форма вже відкрита. Вона має вийти на передній план без створення іншої форми.

Зверніть увагу, що **Reset to Defaults** зберігає стандартні параметри одразу. Якщо хочете зберегти попередню конфігурацію, перед тестом виконайте наступне.

```powershell
Set-Location -LiteralPath 'C:\Users\user\Desktop\rust_dev'
$cfg = Join-Path $env:APPDATA 'LangOSD\config.toml'
Copy-Item -LiteralPath $cfg -Destination "$cfg.$(Get-Date -Format 'yyyyMMdd-HHmmss').bak"
```

Натисніть **Reset to Defaults**. Очікуються X 50%, Y 85%, Size 100%, Corner Radius 35%, Opacity 92%, Duration 900 ms, Theme System і Font Default. Прапорець автозапуску не змінюється.

## 4. Перевірка Start with Windows

Під час цього тесту шлях вказуватиме на збірку з Desktop. Після перевірки вимкніть прапорець. Запис належить лише поточному користувачеві, а його стан читається з реєстру при кожному відкритті форми.

1. Увімкніть **Start with Windows**.
2. У PowerShell виконайте обидва рядки.

```powershell
Set-Location -LiteralPath 'C:\Users\user\Desktop\rust_dev'
Get-ItemPropertyValue -LiteralPath 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run' -Name 'LangOSD'
```

Очікуваний результат разом із лапками — `"C:\Users\user\Desktop\rust_dev\target\release\langosd.exe"`.

3. Закрийте форму, відкрийте її знову й перевірте, що прапорець увімкнений. Тепер вимкніть **Start with Windows**.
4. Виконайте перевірку видалення.

```powershell
Set-Location -LiteralPath 'C:\Users\user\Desktop\rust_dev'
$key = [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey('Software\Microsoft\Windows\CurrentVersion\Run')
try { $null -eq $key -or $null -eq $key.GetValue('LangOSD') } finally { if ($key) { $key.Dispose() } }
```

Очікується **True**. Інші записи автозапуску залишаються без змін. Для постійного використання спочатку перенесіть готовий файл у постійну папку, завершіть поточну копію через **Exit**, запустіть файл із нового місця й лише тоді ввімкніть автозапуск.

## 5. Виявлення розкладки та вихід

1. Закрийте форму налаштувань. У Блокноті клацніть у текстовому полі, зачекайте секунду та кілька разів натисніть **Ctrl + Shift**. Очікується один показ на зміну. Після швидкого повторного перемикання згасання починається заново.
2. Повторіть у пошуку Провідника, «Параметрах», Paint із активним засобом введення тексту або Windows Terminal. Для перемикання можна також використати **Win + Пробіл**. Звірте код з індикатором Windows.
3. Перемкніть мову через панель завдань мишею. Скасування без вибору та звичайні переходи через **Alt + Tab** мають бути тихими.
4. Клацніть іконку LangOSD правою кнопкою й виберіть **Exit**. Іконка та плашка мають зникнути. Перевірте завершення процесу з розділу 1.

```powershell
Set-Location -LiteralPath 'C:\Users\user\Desktop\rust_dev'
$osd.WaitForExit(3000)
Get-Process -Name langosd -ErrorAction SilentlyContinue
```

Очікується **True** і порожній список процесів. Якщо запущено окремий CLI-перегляд, він працюватиме незалежно від трею.

## 6. Діагностика та збірка

У разі проблем із перемиканням завершіть фонову копію через **Exit** і запустіть debug у PowerShell.

```powershell
Set-Location -LiteralPath 'C:\Users\user\Desktop\rust_dev'
& 'C:\Users\user\Desktop\rust_dev\target\debug\langosd.exe'
```

Для діагностики трею спочатку завершіть інші копії LangOSD. Перевірте правий клік на іконці, закриття меню кліком за його межами й подвійний лівий клік. У debug-журналі шукайте `[tray]` з полями `wparam`, `lparam` та `send_flags`. У звичайному форматі `0x205` означає відпускання правої кнопки, а `0x203` — подвійний лівий клік. Якщо журнал порожній, перевірте, чи саме debug-екземпляр володіє іконкою. Прапорець `--preview` іконку не створює.

Повторіть проблемну дію й збережіть рядки `[foreground]`, `[baseline]`, `[change]`, `[settings]`, `[draw]`, `[show]`, `[hide]` та `[error]` з мітками часу. Не потрібно надсилати текст документа. Завершіть debug через **Exit** у треї.

Щоб відкрити незалежне прев’ю без іконки, виконайте наступне. Для виходу натисніть **Ctrl + C** у цьому PowerShell.

```powershell
Set-Location -LiteralPath 'C:\Users\user\Desktop\rust_dev'
& 'C:\Users\user\Desktop\rust_dev\target\debug\langosd.exe' --preview
```

Перед повторною збіркою закрийте всі копії, що використовують відповідні файли. Потрібні Rust MSVC, Visual Studio Build Tools і Windows SDK з `rc.exe`. Сценарій `build.rs` використовує шлях із змінної `RC` або шукає x64-компілятор ресурсів у Windows Kits. Ресурс 101 містить готову іконку `assets/app.ico` у розмірах 16, 24, 32, 48 і 256 px. Вихідний малюнок — `assets/FluentTranslate32Filled.svg` з [Fluent UI System Icons від Microsoft](https://github.com/microsoft/fluentui-system-icons/blob/main/LICENSE). Збірка не потребує SVG-рендерера. Статичне підключення MSVC CRT визначено в `.cargo\config.toml`.

```powershell
Set-Location -LiteralPath 'C:\Users\user\Desktop\rust_dev'
cargo fmt --check
cargo check
cargo clippy --all-targets -- -D warnings
cargo test
cargo test desktop_smoke -- --ignored --nocapture
cargo build
cargo build --release
(Get-Item -LiteralPath 'C:\Users\user\Desktop\rust_dev\target\release\langosd.exe').Length
```

Під час окремого інтерактивного тесту приблизно дві секунди не перемикайте вікна. Звичайні тести перевіряють формат команди автозапуску без зміни реального ключа Run.
