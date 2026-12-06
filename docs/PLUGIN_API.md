# Контракт модуля

Документ описывает всё, что нужно стороннему разработчику, чтобы собрать модуль для Project Hub.

## 1. Модель исполнения

Модуль — это WebAssembly-модуль (`wasm32-unknown-unknown`), который:

* экспортирует `hub_call`, `hub_alloc` и желательно `hub_free`;
* экспортирует свою линейную память под именем `memory`;
* может импортировать host-функции из пространства имён `env`.

Модуль не содержит разметки, скриптов и стилей. Он возвращает описание интерфейса, которое
ядро отрисовывает своими компонентами. Это гарантирует единый визуальный язык всех модулей и
исключает появление чужого кода в окне приложения.

## 2. Манифест

Файл `manifest.json` в корне каталога модуля:

```json
{
  "id": "hub.demo.diagnostics",
  "name": "Diagnostics",
  "version": "0.1.0",
  "description": "Описание модуля",
  "author": "Автор",
  "homepage": "https://example.invalid",
  "apiVersion": "1.0.0",
  "runtime": "wasm",
  "entry": "bin/demo.wasm",
  "icon": "icon.png",
  "permissions": ["state:read", "state:write", "events:emit", "host:metrics"],
  "capabilities": ["realtime"]
}
```

Поля и правила валидации:

| Поле | Обязательное | Правило |
| --- | --- | --- |
| `id` | да | `[a-z][a-z0-9._-]{1,63}`, уникален в каталоге. |
| `name` | да | Непустая строка. |
| `version` | да | Semver (`semver::Version`). |
| `apiVersion` | да | Semver. Major-версия должна совпадать с версией API ядра. |
| `runtime` | нет | Сейчас только `wasm`. |
| `entry` | да | Путь к `.wasm` внутри каталога модуля, без `..` и абсолютных путей. |
| `permissions` | нет | Только известные ядру разрешения. |
| `capabilities` | нет | Сейчас только `realtime` — включает тикер ядра. |

Структура каталога модуля:

```
my-module/
├── manifest.json
└── bin/
    └── my-module.wasm
```

### Разрешения

| Разрешение | Что даёт | Риск |
| --- | --- | --- |
| `log:write` | запись в общий журнал; выдаётся неявно | низкий |
| `state:read`, `state:write` | собственное состояние модуля | низкий |
| `events:emit` | публикация событий в шину ядра | средний |
| `host:metrics` | память, время работы, счётчики ядра | низкий |
| `music:yandex` | аккаунт и каталог Yandex Music через службу `music` | высокий |
| `audio:play` | запуск общего аудиоплеера через службу `media` | средний |

Неизвестные разрешения отклоняются при установке. Разрешение можно отозвать на лету;
модуль сразу увидит его отсутствие в следующем вызове.

### Пакет `.ehub`

Готовый модуль распространяется одним файлом `.ehub` — это ZIP с несжатыми (stored)
записями. Внутри обязательны `manifest.json` в корне и файл, указанный в `entry`; также
могут лежать `icon`, `README.md` и ресурсы разрешённых типов (`.json`, `.wasm`, `.md`,
`.png`, `.jpg`, `.jpeg`, `.svg`, `.ico`, `.txt`). Ограничения: 64 MiB на пакет, 16 MiB на
файл, 48 MiB суммарно, 256 записей. Ядро проверяет центральный каталог, CRC, имена
(обход путей, зарезервированные имена Windows, дубликаты) и свободное место, распаковывает
во временный каталог внутри `plugins/`, повторно читает манифест и только затем
атомарно переименовывает каталог в `plugins/<id>`.

Сборка и упаковка:

```powershell
npm run plugin:build:music
npm run plugin:package:music
# artifacts/modules/<id>-<version>.ehub
```

Установка выполняется в разделе **Modules** кнопкой «установить пакет .ehub...»: сначала
показывается сводка (id, версия, api, права, размер), затем подтверждение.

## 3. ABI

### Экспорты модуля

```rust
/// Выделение буфера в линейной памяти модуля.
/// Возвращает указатель; хост освобождает память через hub_free.
#[no_mangle]
pub extern "C" fn hub_alloc(len: i32) -> i32;

/// Освобождение буфера, выделенного hub_alloc.
#[no_mangle]
pub extern "C" fn hub_free(ptr: i32, len: i32) {}

/// Точка входа: хост передаёт JSON-запрос и ждёт JSON-ответ.
/// Младшие 32 бита результата — длина, старшие 32 — указатель на ответ.
#[no_mangle]
pub extern "C" fn hub_call(req_ptr: i32, req_len: i32) -> i64 { /* ... */ }
```

### Импорты модуля (host-функции)

```rust
extern "C" {
    /// Запись строки в общий журнал приложения.
    fn hub_log(ptr: *const u8, len: i32);
    /// Публикация события в шину ядра. Требует events:emit.
    fn hub_emit(ptr: *const u8, len: i32);
    /// Вызов привилегированной службы ядра.
    /// Возвращает число записанных байт или отрицательный код:
    /// -1 неизвестная служба, -2 нет разрешения, -3 нет памяти, -4 мал буфер.
    fn hub_host_call(kind_ptr: *const u8, kind_len: i32, out_ptr: *mut u8, out_cap: i32) -> i32;
}
```

Служба `metrics` возвращает JSON:

```json
{
  "rssBytes": 62914560,
  "uptimeMs": 42130,
  "startupMs": 118.4,
  "modulesInstalled": 1,
  "modulesEnabled": 1,
  "wasmInstances": 1,
  "pluginCalls": 12,
  "coreApiVersion": "1.0.0"
}
```

### Привилегированные службы

Строка, которую модуль передаёт в `hub_host_call`, — это JSON-конверт:

```json
{ "service": "music", "op": "search", "args": { "query": "muse", "type": "all", "page": 0 } }
```

Ответ всегда имеет вид `{ "ok": true, "data": ... }` либо `{ "ok": false, "code": "...", "error": "..." }`.
Коды ошибок: `auth`, `network`, `api`, `rate_limit`, `input`, `storage`, `unsupported`.
Служба доступна только при выданном разрешении, иначе `hub_host_call` возвращает `-2`.

#### `music` (`music:yandex`)

Единая точка доступа к аккаунту и каталогу Yandex Music. Модуль не видит токен,
не открывает сокеты и не получает ссылки на поток.

| `op` | `args` | Результат |
| --- | --- | --- |
| `status` | — | `{connected, login?, warning?}` |
| `authStart` | — | `{userCode, verificationUrl, expiresIn, interval}` |
| `authPoll` | — | `{status: pending/success/expired/denied/idle/error}` |
| `logout` | — | `{connected: false}` |
| `search` | `query`, `type`, `page` | `{tracks, artists, albums, playlists}` |
| `album` | `id` | альбом с треками |
| `artist` | `id` | `{artist, albums, tracks}` |
| `liked` | — | `{uid, tracks, ids}` (первые 200 треков с метаданными и все идентификаторы) |
| `likedIds` | — | `{ids}` — только идентификаторы отмеченных треков |
| `tracks` | `ids` | `{tracks}` — метаданные до 200 треков по идентификаторам (для листания коллекции) |
| `playlists` | — | `{uid, playlists}` без треков |
| `playlist` | `uid`, `kind` | плейлист с первыми 200 треками |
| `like` | `trackId`, `liked` | `{liked}` |
| `lyrics` | `trackId`, `title?`, `artist?` | `{trackId, source, text, note}` — текст песни |
| `timedLyrics` | `trackId`, `title?`, `artist?`, `album?`, `durationMs?` | `{trackId, source, lines}` — текст с таймкодами |
| `wave` | `station?`, `queue?` | `{station, batchId?, tracks}` — следующая партия персонального радио |
| `waveFeedback` | `station?`, `type`, `trackId?`, `batchId?`, `totalPlayedSeconds?` | `{accepted: true}` |

`wave` без `queue` начинает сессию «Моей волны» (станция `user:onyourwave`) и сообщает
службе о старте радио. `queue` — идентификатор последнего трека предыдущей партии: так
станция продолжает сессию. `waveFeedback` принимает `radioStarted`, `trackStarted`,
`trackFinished`, `skip`, `like` и `dislike`; значения `unlike`/`undislike` передаются как
есть, но станция может их отклонить. Обычно модулю не нужно вызывать службу вручную:
общий плеер сам отправляет события станции.

Ссылка на аудиопоток модулю не выдаётся: ядро резолвит её внутри службы `media`.

`lyrics` сначала запрашивает подписанный текст у Яндекса по идентификатору трека —
это авторитетный источник. Публичные индексы lyrics.ovh и Genius используются только
для однозначных original-треков: ремиксы, live, каверы, демо и другие версии не получают
чужой текст по совпадению названия. Результат Genius сверяется по исполнителю, названию,
признакам версии, альбому и длительности. Поле `source` равно `"yandex"`, `"lyricsovh"`,
`"genius"` или `null`; технические ошибки источников не показываются пользователю —
это обычное состояние «текст не найден». Текст не содержит временных меток и не
выдаётся за синхронизированное караоке.

Для караоке ядро отдельно запрашивает текст с настоящими временными метками: Better Lyrics
(TTML с пословными метками, QQ QRC, Kugou LRC), затем LRCLIB (построчный LRC). Обычный текст
никогда не превращается в караоке: если меток нет, переключатель караоке недоступен.

Если Better Lyrics не дал результат, пробуется Unison — публичная база текстов с временными
метками для некоммерческих и open-source проектов. Её лицензия требует указать Unison и автора
текста, поэтому ответ без обеих ссылок отклоняется; в панели текста обе ссылки показываются внизу.
LRCLIB дополнительно разбирает `lyricsfile` YAML: если запись содержит пословные метки, они
используются вместо построчного LRC.

Ответ ограничен буфером вызова (256 KiB); служба сама урезает длинные списки.

#### `media` (`audio:play`)

Единственный аудиодвижок приложения. Состояние живёт в ядре, поэтому переход между
модулями не останавливает воспроизведение. Модуль не получает URL потока: он передаёт
трек, очередь и позицию, а ссылку ядро резолвит само.

| `op` | `args` | Результат |
| --- | --- | --- |
| `play` | `track`, `queue`, `index`, `station?`, `batchId?` | полное состояние плеера |
| `state` | — | полное состояние плеера |
| `setPlaying` | `playing` | полное состояние плеера |
| `feedback` | `kind` (`like`/`dislike`) | полное состояние плеера |
| `like` | — | полное состояние плеера, отметка текущего трека переключена |
| `setLiked` | `trackId`, `liked` | полное состояние плеера |
| `history` | — | массив `{playedAt, track, station?}` (до 200 последних записей) |
| `next` | — | полное состояние плеера |
| `stop` | — | пустое состояние |

Формат трека:
`{id, title, artists, artistIds?, album?, albumId?, coverUrl?, durationMs?, liked?}`.
`artistIds` и `albumId` нужны панели плеера, чтобы открыть карточку исполнителя или
альбом; `liked` повторяет состояние аккаунта. Если передан `station`, сессия считается
радиостанцией: когда очередь заканчивается, ядро само запрашивает следующую партию
через службу `music` и продолжает воспроизведение. `batchId` — маркер текущей партии;
ядро не отдаёт его модулю в состоянии плеера и использует только для обратной связи
станции. `feedback` с `dislike` отправляет дизлайк и переключает трек.

Историю прослушиваний ведёт ядро: `media-history.json` в каталоге данных переживает
перезапуск приложения, а `history` отдаёт до 200 последних записей модуля, который её
запросил. `playedAt` — время Unix в миллисекундах.

Ядро публикует событие `media/state` после каждого изменения; глобальная панель плеера
рисуется хостом.

## 4. Протокол обмена

### Запрос ядра → модуль

```json
{
  "op": "describe",
  "now": 1767225600000,
  "event": null,
  "args": null,
  "state": { "counter": 12 },
  "permissions": ["log:write", "state:read", "state:write"],
  "locale": "ru",
  "core": { "apiVersion": "1.0.0" }
}
```

* `op` — `describe` (первый вызов) или `event`;
* `now` — время Unix в миллисекундах;
* `event` — описание события: `{"type": "tick" | "action" | "input", "id": "...", "action": "...", "payload": {...}}`;
* `state` — состояние модуля; пустое, если нет разрешения `state:read`;
* `permissions` — список выданных разрешений;
* `locale` — язык интерфейса (`en` или `ru`); в старых ядрах поля нет, SDK возвращает `en`.

### Ответ модуля → ядру

```json
{
  "ui": { "type": "stack", "children": [] },
  "state": { "counter": 13 }
}
```

* `ui` — дерево интерфейса (см. раздел 5);
* `state` — новое состояние модуля; сохраняется, только если выдано `state:write`.
  Состояние события `input` (нажатие клавиши) остаётся в памяти и записывается на диск
  при следующем вызове, чтобы большой кэш каталога не переписывался на каждый символ.

## 5. Дерево интерфейса

Узел описывается объектом с полем `type`. Неизвестные поля игнорируются, неизвестные типы
выводятся как пустые — модуль не может сломать интерфейс.

| `type` | Поля | Назначение |
| --- | --- | --- |
| `stack` | `dir` (`vertical`/`horizontal`), `gap`, `children` | Раскладка. |
| `panel` | `title`, `subtitle`, `children` | Панель с заголовком. |
| `grid` | `columns`, `children` | Сетка. |
| `heading` | `value` | Заголовок. |
| `text` | `value`, `size` (`sm`/`md`/`lg`), `icon` | Текст; `icon` рисуется перед текстом. |
| `metric` | `label`, `value`, `unit` | Показатель. |
| `kv` | `items: [{key, value}]` | Таблица ключ-значение. |
| `list` | `items: [{title, subtitle, badge, tone}]` | Список. |
| `table` | `columns: [..]`, `rows: [[..]]` | Таблица. |
| `bar` | `label`, `value`, `max` | Полоса прогресса. |
| `log` | `items: [{ts, level, message}]` | Журнал. |
| `badge` | `value` | Метка. |
| `button` | `id`, `label`, `action`, `variant`, `icon` | Кнопка; нажатие приходит событием `action`. |
| `input` | `id`, `label`, `placeholder`, `value` | Поле ввода; изменения приходят событием `input`. |
| `permission` | `permission`, `title`, `description` | Запрос разрешения у пользователя. |
| `image` | `src`, `alt`, `size` | Обложка; `size` — сторона в пикселях (24…160). |
| `link` | `label`, `href` | Кнопка, открывающая ссылку `https://` в системном браузере. |
| `tabs` | `items: [{label, action, active}]` | Переключатель разделов модуля. |
| `hero` | `kicker`, `title`, `subtitle`, `description`, `cover`, `badge`, `actions` | Крупный баннер станции, альбома или исполнителя. |
| `shelf` | `title`, `subtitle`, `action`, `actionLabel`, `children` | Горизонтальная полка карточек. |
| `card` | `cover`, `title`, `subtitle`, `badge`, `action` | Карточка обложки; нажатие приходит событием `action`. |
| `track` | `index`, `cover`, `title`, `subtitle`, `duration`, `active`, `liked`, `preview`, `unavailable`, `playAction`, `likeAction` | Строка трека с воспроизведением и лайком. |
| `timedLyrics` | `lines: [{text, startMs, endMs?, words?}]`, `source?`, `sync`, `trackId?` | Необязательный узел: синхронизированный текст для дока оболочки. Старые оболочки игнорируют неизвестный тип. |
| `divider`, `spacer` | — | Разделители. |

Общий для всех узлов атрибут `tone`: `default`, `muted`, `ok`, `warn`, `err`, `accent`.
Узел внутри горизонтального `stack` может задать `grow: true` и занять свободное место.

### Иконки

Иконки рисует оболочка. Модуль передаёт только семантическое имя действия в поле
`icon` (`button`, `text`), а приложение берёт глиф из набора активной темы: модуль
не рисует картинки сам и не зависит от шрифта пользователя.

У кнопки поле `icon` заменяет подпись — `label` остаётся подсказкой и доступным
именем кнопки. У текста иконка рисуется перед надписью.

Поле необязательное и аддитивное: оболочка, которая о нём не знает, рисует узел
как раньше, поэтому старый `.ehub` работает без пересборки модуля.

## 6. События

| Событие | Когда | Поля |
| --- | --- | --- |
| `tick` | Тикер ядра для модулей с возможностью `realtime`. | `payload.now` |
| `action` | Нажата кнопка. | `id` — идентификатор узла, `action` — команда. |
| `input` | Изменено поле ввода. | `id`, `value` |

Модуль отвечает на событие новым деревом интерфейса и новым состоянием.

## 7. Использование SDK

```toml
[dependencies]
hub-sdk = { path = "../hub-sdk" }
```

```rust
use hub_sdk::{alloc, format_bytes, free, host_call, log, pack, read_request, Request};
use serde_json::{json, Value};

#[no_mangle]
pub extern "C" fn hub_call(req_ptr: i32, req_len: i32) -> i64 {
    let Some(request) = read_request(req_ptr, req_len) else {
        return 0;
    };

    let response = handle(&request);
    let data = serde_json::to_vec(&response).unwrap_or_default();
    let ptr = alloc(data.len() as i32);
    unsafe { std::ptr::copy_nonoverlapping(data.as_ptr(), ptr as *mut u8, data.len()) };
    pack(ptr, data.len() as i32)
}

#[no_mangle]
pub extern "C" fn hub_alloc(len: i32) -> i32 {
    alloc(len)
}

#[no_mangle]
pub extern "C" fn hub_free(ptr: i32, len: i32) {
    free(ptr, len);
}

fn handle(request: &Request) -> Value {
    let mut state = request.state.clone();
    let counter = state.get("counter").and_then(Value::as_u64).unwrap_or(0) + 1;
    state.insert("counter".to_string(), json!(counter));

    let mut buffer = vec![0u8; 2048];
    let metrics = host_call("metrics", &mut buffer).ok();

    json!({
        "ui": {
            "type": "metric",
            "label": "counter",
            "value": counter.to_string(),
        },
        "state": state,
    })
}
```

## 8. Сборка модуля

```powershell
cargo build --target wasm32-unknown-unknown --release
```

Готовый `.wasm` кладётся в каталог модуля (путь указывается в `entry`), каталог устанавливается
из раздела **Modules** или копируется в `%APPDATA%\com.projecthub.desktop\plugins\<id>`.
Состояние модуля хранится в `%APPDATA%\com.projecthub.desktop\state\<id>.json`.

Полный рабочий пример — в `plugins/demo`, пример прикладного модуля с сетью, аккаунтом и
общим плеером — в `plugins/yandex-music`.
