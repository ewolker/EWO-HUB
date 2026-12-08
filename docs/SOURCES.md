# Источники музыки и `TrackKey`

Документ описывает общую модель источников, введённую в Phase 1. Она нужна, чтобы
добавление локальной библиотеки или второго аудиосервиса не потребовало переписывать
очередь, историю, кэш потоков и общий плеер.

## 1. Статус

Готово:

* стабильный `SourceId` и реестр источников;
* общий `TrackKey { source, trackId }` в Rust и TypeScript;
* capabilities и проверка операции до сетевого запроса;
* Yandex-адаптер через существующий `MusicService`;
* source-aware очередь, история, лайки, restore, кэш потоков, single-flight и prefetch;
* передача `source` через IPC и playback recovery;
* совместимость старых данных без `source` (читаются как `yandex`).

Не реализовано и не входит в Phase 1:

* локальная библиотека, импорт файлов, сканирование, теги и локальное воспроизведение;
* второй аудиоисточник;
* универсальная идентификация записи (ISRC, MusicBrainz, акустический отпечаток);
* дисковый аудиокэш, Discovery, распознавание музыки и новый интерфейс источников.

## 2. `SourceId`

`SourceId` — стабильный технический идентификатор источника, а не отображаемое
название. Формат: строчная ASCII-буква, затем строчные буквы, цифры, `.`, `_` или `-`;
максимум 64 символа.

```text
yandex        — Yandex Music, первый и пока единственный источник
local         — зарезервирован для будущей локальной библиотеки (не реализован)
```

Идентификатор попадает в очередь, историю и ключи кэша. Переименование провайдера в
интерфейсе не должно менять `SourceId`, иначе сохранённые данные станут нечитаемыми.
Отображаемое название (`SourceDescriptor.name`) — отдельное поле.

Реализация: `src-tauri/src/plugin/services/source.rs`.

## 3. `TrackKey`

`TrackKey` — идентичность композиции **внутри одного источника**:

```rust
TrackKey::new("yandex", "12345")
TrackKey::new("local", "12345")
```

Это разные ключи. `source` и `track_id` вместе участвуют в сравнении, хэшировании,
сериализации, LRU-кэше, single-flight и проверках «это всё ещё тот же трек».

`TrackKey` — не универсальная идентичность записи. Один и тот же трек, опубликованный
в двух сервисах, останется двумя разными ключами. ISRC, MusicBrainz, AcoustID и
акустические отпечатки — отдельные будущие механизмы, их нельзя подменять сравнением
`TrackKey`.

Реализация:

* Rust: `src-tauri/src/plugin/services/track.rs`;
* TypeScript: `src/lib/track-key.ts`;
* JSON-представление: `{ "source": "yandex", "trackId": "12345" }`.

TypeScript-помощники:

```ts
trackKeyOf(track);          // { source, trackId } с legacy-значением yandex
sameTrackKey(a, b);         // сравнение source + trackId
encodeTrackKey(key);        // непрозрачная строка для PlaybackRecovery
decodeTrackKey(identity);   // обратное преобразование
```

`PlaybackRecovery` сравнивает только непрозрачную identity, полученную из `TrackKey`.
Поэтому запоздавший ответ для старого трека не может перезагрузить новый трек с тем же
`id`, но другим источником.

## 4. Реестр и capabilities

Реестр (`SourceRegistry`) создаётся при старте и дальше только читается. Он не сканирует
манифесты модулей и не создаёт второй Plugin Manager: источник — это провайдер
воспроизводимых треков, а не UI-модуль.

```rust
SourceDescriptor::new(
    SourceId::yandex(),
    "Yandex Music",
    SourceCapabilities::all(),
)
```

Capabilities:

| Возможность | Что означает | Yandex |
| --- | --- | --- |
| `stream` | умеет выдавать воспроизводимую ссылку | да |
| `metadata` | альбомы, исполнители, треки, текст | да |
| `search` | поиск по каталогу | да |
| `collection` | плейлисты и пользовательская коллекция | да |
| `likes` | отметки «нравится» | да |
| `radio` | персональная волна и обратная связь | да |

Источник не обязан поддерживать всё. Например, будущий `local` сможет объявить только
`stream` и `metadata`, и вызов поиска вернёт `unsupported`, а не пустой ответ и не
запрос к Яндексу.

Повторная регистрация того же `SourceId` отклоняется с `SourceRegistryError::Duplicate`.
Неизвестный или синтаксически неверный источник возвращает `ServiceError` с кодом
`unsupported`. Отображаемое название вроде `"Yandex Music"` идентификатором не является.

## 5. Единые операции

Общий контракт источника состоит из возможностей, а не из обязательных методов:
метаданные, поиск, коллекция, лайки, радио и поток проверяются через capabilities.
Конкретная реализация остаётся в адаптере.

### Поток

`MusicService::stream_url_cached(&TrackKey, force)` — единственная точка резолва ссылки:

1. проверяет источник и capability `stream`;
2. проверяет, что у источника есть адаптер (сейчас только Yandex);
3. отдаёт `TrackKey` в общий `StreamCache` с TTL, LRU и single-flight.

`MediaService` не знает про Яндекс: он получает `StreamResolver` и передаёт ему ключ.
Предзагрузка следующего трека использует тот же `TrackKey` и тот же кэш. Если у двух
источников совпадает `trackId`, записи кэша не смешиваются.

### Каталог, поиск, коллекция, лайки

Модуль по-прежнему вызывает `hub_host_call("music")`. В `args` можно передать
необязательный `source`; без него используется `yandex` для совместимости:

```json
{ "service": "music", "op": "search",
  "args": { "query": "muse", "type": "all", "source": "yandex" } }
```

`MusicService::handle` проверяет capability операции до запроса:

| Операция | Capability |
| --- | --- |
| `search` | `search` |
| `album`, `artist`, `tracks`, `playlist`, `lyrics`, `timedLyrics` | `metadata` |
| `playlists` | `collection` |
| `liked`, `likedPage`, `likedIds`, `like` | `likes` |
| `wave`, `waveFeedback` | `radio` |

`status`, `authStart`, `authPoll`, `logout` относятся к аккаунту Yandex и не имеют
кросс-источникового смысла. Ссылка на поток модулю не выдаётся, токен и сеть остаются
в ядре.

### Плеер, очередь и история

`MediaTrack.source` — строка, по умолчанию `"yandex"`:

```json
{ "id": "12345", "source": "yandex", "title": "...", "artists": ["..."], "available": true }
```

Source-aware операции:

* `play`, `jump`, `step`, `restore_queue` — сравнение текущего трека по `TrackKey`;
* `remove_at`, `move_track`, `clear_queue` — позиция текущего трека ищется по ключу;
* история — записи с одинаковым `id` из разных источников не схлопываются;
* лайки — кэш аккаунта Яндекса применяется только к трекам `source = "yandex"`;
* `refresh_media_stream(trackId, source?)` — принимает источник, проверяет его до и
  после сетевого запроса и не подменяет неизвестный источник Яндексом;
* prefetch — ключ следующего трека включает `source`, поэтому совпадающий `id` из
  другого источника не получит чужую ссылку;
* playback recovery — identity включает источник, поэтому запоздавший ответ старого
  трека отбрасывается.

## 6. Подключение нового источника

1. Выбрать стабильный `SourceId` и не менять его при переименовании UI.
2. Добавить `SourceDescriptor` с реальными capabilities. Не заявлять capability,
   которой нет: лучше `unsupported`, чем ложный успех.
3. Зарегистрировать его в `SourceRegistry::with_yandex()` (или заменить на явную
   сборку реестра при старте). Повторная регистрация должна падать, а не заменять
   существующий источник.
4. Реализовать адаптер операций. Если операция пока не поддерживается, вернуть
   `unsupported`; не проксировать её в Яндекс.
5. Если источник умеет поток, добавить ветку в `MusicService::stream_url_cached` /
   `StreamResolver`. Кэш, TTL, LRU и single-flight переиспользуются, второй кэш не
   создаётся.
6. Если источник отдаёт треки в модуль, заполнять `source` и `available`, не
   переиспользовать Yandex `artistId`/`albumId`.
7. Добавить тесты: коллизия `id`, неизвестный источник, отсутствующая capability,
   сериализация старых данных, очередь/история/prefetch с двумя источниками.

Пример будущего `local` (только декларация, файловый диалог и воспроизведение в Phase 1
не реализованы):

```rust
let local = SourceDescriptor::new(
    SourceId::parse("local")?,
    "Local files",
    SourceCapabilities::none()
        .with(SourceCapability::Stream)
        .with(SourceCapability::Metadata),
);
registry.register(local)?;
```

Такой источник сразу получит корректный `unsupported` для поиска, коллекции и радио.
Его треки смогут лежать в общей очереди рядом с Яндексом, потому что очередь сравнивает
`TrackKey`, а не `id`.

## 7. Границы доверия

* Реестр не загружает нативный код и не доверяет манифесту модуля.
* Сторонний модуль не выбирает произвольный источник: неизвестный `source` отклоняется,
  а известный без адаптера — тоже.
* Токен, сеть и подписанные ссылки остаются в ядре. Модуль получает метаданные и
  состояние плеера без URL потока.
* Ошибки источников не содержат токенов и внутренних URL; для модуля это код
  `unsupported`, `network`, `api`, `auth` и т.п.

## 8. Файлы

| Файл | Ответственность |
| --- | --- |
| `src-tauri/src/plugin/services/source.rs` | `SourceId`, capabilities, реестр |
| `src-tauri/src/plugin/services/track.rs` | `TrackKey` |
| `src-tauri/src/plugin/services/stream_cache.rs` | TTL/LRU/single-flight по `TrackKey` |
| `src-tauri/src/plugin/services/music.rs` | Yandex-адаптер и проверка source/capability |
| `src-tauri/src/plugin/services/media.rs` | source-aware очередь, история, лайки, prefetch |
| `src-tauri/src/commands/media.rs` | IPC `refresh_media_stream` с `source?` |
| `src-tauri/src/plugin/host.rs` | `setLiked` с `source?`, совместимость модулей |
| `src/lib/track-key.ts` | TypeScript `TrackKey` и legacy-нормализация |
| `src/lib/playback-recovery.ts` | сравнение непрозрачной source-aware identity |
| `src/components/PlayerBar.tsx` | передача источника в refresh, seek и recovery |

## 9. Совместимость

Отсутствие `source` — единственный признак старых данных. Он читается как `"yandex"`
в Rust (`#[serde(default = "default_source")]`) и в TypeScript (`normalizeTrackSource`).
Пустая строка и `null` также считаются отсутствием. Любое непустое значение
сохраняется как есть и проверяется реестром при операции; оно никогда не переписывается
на `"yandex"` молча.
