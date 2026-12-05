# TDLib — техническая разведка

Статус: **подготовительный этап, кода нет**. Документ отвечает на один вопрос —
что именно мы получим, если возьмём TDLib вместо MTProto-клиента на Python —
и что это будет стоить. Все утверждения помечены: **факт** — со ссылкой на
первоисточник, **оценка** — расчёт или вывод, который предстоит проверить.

Основные источники:

* [TDLib README](https://github.com/tdlib/td) — зависимости, сборка, лицензия;
* [генератор инструкций сборки](https://tdlib.github.io/td/build.html) — официальный
  рецепт под Windows x64;
* [td_json_client](https://core.telegram.org/tdlib/docs/td__json__client_8h.html) —
  C-интерфейс;
* [схема td_api.tl](https://github.com/tdlib/td/blob/master/td/generate/scheme/td_api.tl)
  (1 277 558 Б) — единственный источник правды по API;
* [Telegram Database Library](https://core.telegram.org/tdlib) и
  [Getting started](https://core.telegram.org/tdlib/getting-started);
* crates.io, GitHub Releases, npm, NuGet — дистрибутивы и привязки.

---

## Этап 1. Бинарник TDLib для Windows x64

### 1.1 Сборка из исходников

Официальный рецепт генерируется на
[tdlib.github.io/td/build.html](https://tdlib.github.io/td/build.html)
(выбор: язык C++, ОС Windows). Для Windows генератор выдаёт:

```powershell
git clone https://github.com/tdlib/td.git
cd td

git clone https://github.com/Microsoft/vcpkg.git
cd vcpkg
git checkout c3867e714dd3a51c272826eea77267876517ed99
bootstrap-vcpkg.bat
vcpkg.exe install gperf:x64-windows openssl:x64-windows zlib:x64-windows
cd ..

mkdir build
cd build
cmake -DCMAKE_BUILD_TYPE=Release -DCMAKE_TOOLCHAIN_FILE:FILEPATH=../../../vcpkg/scripts/buildsystems/vcpkg.cmake ..
cmake --build . --config Release
```

Требования из [README TDLib](https://github.com/tdlib/td#dependencies): компилятор
C++17 (MSVC 19.1+, то есть Visual Studio 2017.7 и новее), **OpenSSL**, **zlib**,
**gperf** (только для сборки), **CMake 3.10+** (только для сборки), PHP (только
генерация документации).

Для машин с малой памятью README предлагает `php SplitSource.php`: по данным
TDLib, clang 6.0 с libc++ занимает меньше 500 МБ RAM на файл, GCC 4.9/6.3 —
меньше 1 ГБ.

**Факт — состояние машины.** Visual Studio Build Tools 2022 с компонентом
VC.Tools.x86.x64 установлены. **CMake не установлен, vcpkg не установлен.**
winget доступен, то есть оба ставятся, но это установка системного ПО и
требует согласия пользователя.

**Факт — TDLib не публикует GitHub Releases.** API
`https://api.github.com/repos/tdlib/td/releases` возвращает пустой список;
теги есть (v1.8.0, v1.7.0, …, v1.0.0). Официальных сборок «из коробки» на
GitHub нет.

### 1.2 Размер итоговой библиотеки

На Windows динамическая библиотека называется **tdjson.dll** (на Linux —
`libtdjson.so`, на macOS — `libtdjson.dylib`; это же подтверждает документация
npm-пакета `tdl` и NuGet-пакета `TDLib`).

**Факт — реальные размеры готовых сборок:**

| Источник | Файл | Размер |
| --- | --- | --- |
| npm `prebuilt-tdlib@td-1.8.30` | `prebuilds/tdlib-windows-x64/tdjson.dll` | **26 637 824 Б (25,4 МиБ)** |
| npm `@tdlib-native/tdjson-win32-x64` | `tdjson-x64.dll` | **34 243 584 Б (32,7 МиБ)** |
| npm `@tdlib-native/tdjson-win32-ia32` | `tdjson-x32.dll` | 23,3 МБ |
| GitHub Releases tdlib-rs v1.4.0 | `tdlib-1.8.61-windows-x86_64.zip` | 133 487 699 Б (архив: статика + shared + заголовки + примеры) |
| npm `prebuilt-tdlib@td-1.8.30` | `libtdjson.so` (linux-x64) | 30 572 256 Б |
| npm `prebuilt-tdlib@td-1.8.30` | `libtdjson.dylib` (macOS) | 42 946 176 Б |

**Оценка (следствие):** связка «tdjson.dll + OpenSSL + zlib» в установщике
займёт примерно 35–45 МБ против нынешних 3,3 МБ. Подробности в этапе 7.

### 1.3 Зависимости бинарника

**Факт.** TDLib требует **OpenSSL** (TLS) и **zlib**. Документация NuGet-пакета
`TDLib` прямо говорит: положить `tdjson.dll` (Windows) «optionally
accompanied by other DLL files from the build directory if you want to bundle
OpenSSL and ZLib dependencies as well». То есть при динамической сборке рядом
нужны `libcrypto-3-x64.dll`/`libssl-3-x64.dll` и `zlib1.dll`.

При сборке через vcpkg эти зависимости ставятся пакетами
`openssl:x64-windows` и `zlib:x64-windows` — вместе с ними приезжают и
динамические библиотеки.

Альтернатива — статическая линковка: в vcpkg есть статические варианты, и
tdlib-rs умеет линковать `tdjson` статически (фича `static`). Тогда в
установщик попадает один файл.

### 1.4 Можно ли взять готовый бинарник

**Факт — да, готовые сборки существуют в четырёх местах:**

1. **npm `prebuilt-tdlib`** — теги вида `td-1.8.30`, содержит только
   `tdjson.dll`/`libtdjson.so`/`libtdjson.dylib` + LICENSE. Самый лёгкий
   артефакт для Windows.
2. **npm `@tdlib-native/tdjson-win32-x64`** — свежее (1.8.52+), файл 32,7 МБ.
3. **GitHub Releases tdlib-rs** (FedericoBruzzone/tdlib-rs) — сборки Windows
   x86_64 и arm64, TDLib 1.8.61, в архиве 133 МБ.
4. **NuGet `TDLib` / `tdlib.native`** — актуальная версия 1.8.71
   (24.11.2026).

**Оценка — риск чужих артефактов.** Это бинарники, собранные не нами: их
целостность подтверждается только sha256 из чужого реестра, а обновление
приходит мимо нашего контура. Своя сборка даёт воспроизводимость, но стоит
часа и привязывает нас к MSVC/vcpkg.

### 1.5 Лицензии всех компонентов

| Компонент | Лицензия | Что это значит для нас |
| --- | --- | --- |
| TDLib | **Boost Software License 1.0** (`LICENSE_1_0.txt`) | Коммерческое использование разрешено, copyleft нет. Требуется сохранить уведомление об авторских правах — то есть добавить NOTICE в лицензионные файлы приложения |
| OpenSSL 3 | Apache License 2.0 | Совместима с MIT/Apache-2.0 приложения, требуется уведомление |
| zlib | zlib License | Разрешительная, требуется уведомление |
| gperf | GPLv2+ | Только для сборки, в бинарник не попадает; на готовый бинарник не влияет |
| Схема `td_api.tl` | та же BSL 1.0, что и TDLib | Кодогенерация в наш Rust-код попадает под BSL — уведомление то же |

**Оценка — лицензионных конфликтов нет.** BSL 1.0 не вирусная и не требует
исходников приложения. Обязательное действие одно: NOTICE об авторских
правах TDLib и OpenSSL в дистрибутиве.

---

## Этап 2. Rust FFI к TDLib JSON API

### 2.1 Актуальный C-интерфейс

**Факт** — из [документации td_json_client](https://core.telegram.org/tdlib/docs/td__json__client_8h.html):

```c
int         td_create_client_id(void);
void        td_send(int client_id, const char *request);
const char *td_receive(double timeout);
const char *td_execute(const char *request);
void        td_set_log_message_callback(int max_verbosity_level, td_log_message_callback_ptr callback);
```

Правила, которые важны для реализации:

* `td_send` **можно вызывать из любого потока**;
* `td_receive` **нельзя вызывать одновременно из двух потоков**; документация
  прямо советы вызывать его из выделенного потока;
* `td_execute` — синхронное выполнение, только для запросов, помеченных
  «Can be called synchronously»;
* указатель, возвращённый `td_receive`, **действителен только до следующего
  вызова** `td_receive`/`td_execute` — в Rust это значит «копировать сразу»,
  иначе use-after-free;
* экземпляр не шлёт обновления, пока не отправлен первый запрос;
* старый API `td_json_client_create/send/receive/execute/destroy` помечен как
  «will be removed in TDLib 2.0.0» — строить на нём нельзя;
* JSON-формат: тип объекта в поле `@type`, `int64` и строки — строками,
  `bytes` — base64, сопоставление ответа с запросом — через `@extra`,
  в каждом ответе есть `@client_id`.

### 2.2 Схема обёртки

```rust
// 1. Создание экземпляра — где угодно.
let client_id = unsafe { td_create_client_id() };

// 2. Отправка команды — из любого потока.
let request = br#"{"@type":"getMe","@extra":"42"}"#;
unsafe { td_send(client_id, request.as_ptr() as *const c_char) }

// 3. Приём — только из одного потока, в цикле.
let raw = unsafe { td_receive(1.0) };
if !raw.is_null() {
    // СТРОГО копируем: память освободится на следующем td_receive.
    let json = unsafe { CStr::from_ptr(raw) }.to_owned();
    let value: serde_json::Value = serde_json::from_slice(&json)?;
}
```

Потоки в Rust: один выделенный поток крутит `td_receive` и кладёт разобранный
JSON в `tokio::sync::mpsc`; остальные потоки только `td_send`. Обратная
связь — по `@extra` на стороне ядра: клиент заводит карту «запрос → отправитель».

### 2.3 Существующие Rust-биндинги

**Факт — crates.io (состояние на дату разведки):**

| Крейт | Версия | Обновлён | Загрузки (всего / за месяц) | Состояние |
| --- | --- | --- | --- | --- |
| `tdlib-rs` (FedericoBruzzone) | 1.4.0 | 2026-04-12 | 66 282 / 22 817 | Живой: TDLib 1.8.61, генератор типов из `td_api.tl`, готовые Windows x64 бинарники в релиз��х, фичи `download-tdlib`/`local-tdlib`/`pkg-config`/`static`, MIT + Apache-2.0 |
| `rtdlib` (fewensa) | 1.8.70 | 2026-11-05 | 61 480 / 438 | Только типы (TDLib 1.8.69); фича `sys` требует `libtdjson` при линковке; MSRV 1.89 |
| `tdlib` (melix99) | 0.10.0 | 2023-09-24 | 26 638 / 576 | Устарел, три года без обновлений |
| `rust-tdlib` (antonio-antuan) | 0.4.3 | 2023-04-09 | 22 256 / 462 | Устарел |
| `tdlib-rust` (ankddev) | 1.0.1 | 2025-01-13 | 1 338 / 2 | Yanked |
| `fuyubot-tdlib-sys` | 0.1.3 | 2026-11-09 | 68 / 68 | Совсем новый, генерит FFI из `td_api.tl` |

Смежные, но не TDLib: `teloxide` 0.17.0 (бот-фреймворк поверх Bot API,
2,4 млн загрузок), `grammers-client` 0.12.0 (MTProto-клиент на чистом Rust,
325 тыс. загрузок) — это альтернативы, а не биндинги к TDLib.

### 2.4 Рекомендация: писать свой FFI

**Рекомендация — свой FFI, без крейта.** Обоснование:

1. **Интерфейс маленький.** Это пять C-функций и один колбэк. Обёртка — 150–250
   строк вместе с потоком-приёмником, каналом и разбором ошибок.
2. **Крейты тяжёлые по компиляции.** `rtdlib` генерирует тысячи типов из
   `td_api.tl` (1,2 МБ схемы); по документации самого `rtdlib` компиляция
   только типов на rustc 1.89 съедает **около 6 ГБ RSS** и требует 8 ГБ на
   машину. Нам нужны десятки операций, а не весь API.
3. **Нам нужен не клиент, а слой ядра.** Модель проекта уже держит привилегированные
   службы в ядре (`music`, `media`). Нужна тонкая прослойка «команда → JSON →
   ответ в IPC» с лимитами, отменой и маппингом кодов ошибок TDLib в
   `AppError` — это проще написать самим, чем подгонять чужой API.
4. **Контроль над обновлениями.** Своя обёртка позволяет задать свои правила:
   лимит размера ответа, отбрасывание неизвестных `@type`, защита от
   «а вдруг TDLib пришлёт 10 МБ JSON в один ответ».
5. **Нулевые новые зависимости.** `extern "C"` + `serde_json` (уже есть) —
   ничего нового в `Cargo.toml`.

**Факт — как подключать библиотеку.** Вариант A: линковка на этапе сборки
(`tdjson.lib` как import-библиотека, `RUSTFLAGS=-C link-arg=/LIBPATH:...`
— ровно так описано в README `rtdlib`), DLL кладётся рядом с exe. Вариант B:
динамическая загрузка через `dlopen` — гибче по версии, но требует крейт
(`libloading`), а это новая зависимость. **Рекомендация — вариант A** для
Windows: при установленном Tauri-приложении DLL идёт в каталог приложения,
дополнительных зависимостей Rust не появляется.

---

## Этап 3. Авторизация и жизненный цикл

### 3.1 Flow авторизации личного аккаунта

**Факт — по схеме `td_api.tl`:**

1. **Инициализация.** `setTdlibParameters{use_test_dc, database_directory,
   files_directory, database_encryption_key, use_file_database,
   use_chat_info_database, use_message_database, use_secret_chats, api_id,
   api_hash, system_language_code, device_model, system_version,
   application_version}` → `Ok`.
2. **Ожидание номера.** Приходит обновление
   `updateAuthorizationState{authorization_state: authorizationStateWaitPhoneNumber}`.
3. **Отправка кода.** `setAuthenticationPhoneNumber{phone_number, settings}`,
   где `settings` — `phoneNumberAuthenticationSettings{allow_flash_call,
   allow_missed_call, is_current_phone_number, has_unknown_phone_number,
   allow_sms_retriever_api, firebase_authentication_settings,
   authentication_settings}`.
4. **Ожидание кода.** `authorizationStateWaitCode{code_info:
   authenticationCodeInfo{phone_number, type, next_type, timeout}}`.
   Типы кода: `authenticationCodeTypeTelegramMessage`, `Sms`, `SmsWord`,
   `SmsPhrase`, `Call`, `FlashCall`, `MissedCall`, `Fragment`,
   `FirebaseAndroid`, `FirebaseIos`.
5. **Проверка кода.** `checkAuthenticationCode{code}` → `Ok`.
6. **Двухфакторная аутентификация.** Если включена 2FA — состояние
   `authorizationStateWaitPassword{password_hint, has_recovery_email_address,
   has_passport_data, recovery_email_address_pattern}` →
   `checkAuthenticationPassword{password}` → `Ok`.
7. **Готовность.** `authorizationStateReady`.

Альтернативные ветки, которые надо уметь показывать пользователю:
`authorizationStateWaitOtherDeviceConfirmation{link}` (вход по QR с другого
устройства), `authorizationStateWaitRegistration{terms_of_service}` (новый
номер), `authorizationStateWaitEmailAddress`/`WaitEmailCode` (Telegram
запрашивает email), `authorizationStateWaitPremiumPurchase`.

**Замечание по факту:** отдельной функции `setAuthenticationCode` в схеме
**нет** — код только проверяется. Раньше он назывался иначе, это важно не
переносить из старых примеров.

### 3.2 Где хранить сессию

**Факт.** TDLib сам хранит состояние в `database_directory`, файлы — в
`files_directory`. Оба пути задаются в `setTdlibParameters`.

**Рекомендация:** в каталоге данных приложения:

```
%APPDATA%\com.projecthub.desktop\telegram\tdlib\   <- database_directory
%APPDATA%\com.projecthub.desktop\telegram\files\   <- files_directory
```

**Ключ шифрования БД.** `database_encryption_key` — параметр типа `bytes`
(в JSON — base64). Ключ должен быть один и тот же при каждом запуске, иначе БД
не расшифруется. **Рекомендация:** генерировать один раз (32 случайных байта)
и хранить в DPAPI-хранилище по схеме из [docs/TELEGRAM.md](TELEGRAM.md) —
`secrets/<module-id>.bin`; ключ никогда не попадает в модуль.

### 3.3 Переживание перезапуска

**Факт.** Сессия и БД живут на диске; при следующем старте после
`setTdlibParameters` TDLib присылает `authorizationStateReady` (или
`WaitPassword`, если сессия закрыта паролем) — повторный вход по SMS не нужен.
**Факт.** TDLib требует закрытия всех клиентов до завершения приложения, иначе
данные могут остаться несогласованными — значит, на выходе приложения ядро
обязано вызвать `close`.

**Рекомендация по жизненному циклу:** клиент TDLib живёт в ядре, пока жив хаб
(в отличие от принципа «тикер только для открытого модуля» — это осознанное
исключение, обсуждается в этапе 4). База и файлы — в каталоге данных, поэтому
перезапуск приложения прозрачен.

### 3.4 Выход и удаление модуля

* **Выход из аккаунта:** `logOut` → `authorizationStateLoggingOut` →
  `authorizationStateClosed`. Сервер отзывает сессию на всех устройствах.
* **Закрытие клиента:** `close` → `authorizationStateClosing` → `Closed`.
* **Удаление модуля:** ядро обязано (а) вызвать `logOut` или `close`,
  (б) удалить `database_directory`, `files_directory` и секрет с ключом БД.
  Без (б) «переустановка» модуля начнёт со старой сессии — а это и утечка, и
  неожиданность для пользователя.

---

## Этап 4. Архитектура прав и IPC

### 4.1 Право

**Рекомендация:** новое право `telegram:tdlib`, **риск высокий**, автовыдачи
нет. Обоснование: модуль получает доступ к переписке, контактам и файлам
пользователя — тот же класс данных, что и `music:yandex`, но заметно шире по
объёму и по чувствительности (личная переписка, а не музыкальная библиотека).

**Ключевое ограничение, без которого право бессмысленно:** модуль **не должен**
получать прямой доступ к `tdjson.dll` и не должен уметь отправлять
произвольные команды TDLib. Иначе модуль сможет вызвать `logOut`, прочитать
`getChatHistory` любого чата и скачать любой файл — то есть обойти модель
разрешений целиком. Ядро — единственный владелец клиента; модуль видит только
перечисленный ниже набор операций.

### 4.2 Функции ядра для модуля

Все функции требуют разрешения `telegram:tdlib`; дополнительные проверки
указаны в последнем столбце.

| Функция | Вход | Выход | Проверки |
| --- | --- | --- | --- |
| `tdlib_status` | — | `{state, ready, phoneNumber?, hint?}` | право |
| `tdlib_request_code` | `{phoneNumber}` | `{sent, type, nextType?, timeout?}` | право; телефон нормализуется; не чаще 1 раза в 60 с на номер |
| `tdlib_check_code` | `{code}` | `{ok}` | право; код ≤ 16 символов; не более 3 попыток, дальше — пауза |
| `tdlib_check_password` | `{password}` | `{ok}` | право; пароль не логируется; не более 3 попыток |
| `tdlib_logout` | — | `{ok}` | право; только после явного подтверждения в UI |
| `tdlib_get_me` | — | `{id, firstName, lastName?, username?, phone?}` | право |
| `tdlib_get_chats` | `{limit, offset?, chatList?}` | `{chats[], total}` | право; `limit` ≤ 100 |
| `tdlib_load_chats` | `{limit}` | `{ok}` | право; подгрузка списка, `limit` ≤ 100 |
| `tdlib_get_messages` | `{chatId, fromMessageId?, limit, onlyLocal?}` | `{messages[], hasMore}` | право; `limit` ≤ 100 |
| `tdlib_get_message` | `{chatId, messageId}` | `{message}` | право |
| `tdlib_send_message` | `{chatId, text, replyTo?}` | `{messageId, date}` | право; текст ≤ 4096; троттлинг |
| `tdlib_edit_message` | `{chatId, messageId, text}` | `{message}` | право; только свои сообщения |
| `tdlib_delete_messages` | `{chatId, messageIds[]}` | `{ok}` | право; ≤ 100 id за вызов |
| `tdlib_set_typing` | `{chatId}` | `{ok}` | право; троттлинг 1 раз в 5 с |
| `tdlib_search_messages` | `{chatId, query, limit}` | `{messages[], total}` | право; `limit` ≤ 100; пустой запрос отклоняется |
| `tdlib_get_users` | `{userIds[]}` | `{users[]}` | право; ≤ 100 id |
| `tdlib_get_user_photo` | `{userId, size}` | `{path?, base64?, width, height}` | право; кэш в ядре |
| `tdlib_get_thumbnail` | `{fileId, kind}` | `{path?, base64?, width, height}` | право; < 1 МБ — base64 |
| `tdlib_download_file` | `{fileId, offset?, limit?}` | `{path, size, downloaded, complete}` | право; путь только внутри каталога данных; лимит ответа |
| `tdlib_cancel_download` | `{fileId}` | `{ok}` | право |
| `tdlib_upload_file` | `{path, name, mimeType}` | `{fileId}` | право; путь только из каталога данных |
| `tdlib_send_media` | `{chatId, fileId, caption?}` | `{message}` | право; поддержка фото/видео/документа/голоса/кружка/стикера |
| `tdlib_get_sticker_set` | `{setId}` | `{stickers[]}` | право |
| `tdlib_subscribe` | `{events[]}` | `{ok, active[]}` | право; только из белого набора событий |
| `tdlib_unsubscribe` | — | `{ok}` | право |
| `tdlib_get_storage` | — | `{databaseBytes, filesBytes, fileCount, logBytes}` | право |
| `tdlib_optimize_storage` | `{maxBytes}` | `{ok}` | право; только кэш файлов |

### 4.3 Формат IPC-событий push

Ядро рассылает обновления через существующую шину событий
(`core/events.rs`) в WebView и через `hub_subscribe` — в модули.
Формат — тот же, что у `media/state`:

```json
{
  "kind": "telegram",
  "name": "newMessage",
  "payload": {
    "chatId": 123456,
    "message": { "id": 77, "date": 1767225600, "senderId": 42, "text": "..." }
  }
}
```

Типы событий и источник в TDLib:

| Событие | Обновление TDLib | Содержимое |
| --- | --- | --- |
| `newMessage` | `updateNewMessage{message}` | новое сообщение |
| `messageSent` | `updateMessageSendSucceeded{message, old_message_id}` | доставлено, id присвоен |
| `messageFailed` | `updateMessageSendFailed{message, old_message_id, error}` | ошибка отправки |
| `typing` | `sendChatAction` + `chatActionTyping` (входящее действие приходит как действие чата) | кто печатает |
| `connection` | `updateConnectionState{state}` | сеть: Ready / Connecting / WaitingForNetwork |
| `fileProgress` | `updateFileDownload{file_id, complete_date, is_paused, counts}` | прогресс загрузки |
| `chatUpdated` | `updateChat`-подобные обновления | смена названия, аватара, unread |
| `authorization` | `updateAuthorizationState{authorization_state}` | смена состояния авторизации |

**Два вывода из фактов, которые надо зафиксировать:**

1. **TDLib-обновления приходят всегда, пока жив клиент**, а не только когда
   открыт модуль. Значит, клиент TDLib обязан жить в ядре всё время работы
   приложения — это отступление от принципа «никакой фоновой активности без
   нужды» из AGENTS.md, и его нужно сознательно принять.
2. **Пока модуль закрыт, push ему некуда доставлять.** Ядро должно буферизовать
   новые сообщения (кольцевой буфер на N сообщений) и отдавать их при
   повторном открытии, иначе переписка теряется.

---

## Этап 5. Медиа и файлы

### 5.1 Как TDLib отдаёт медиа

**Факт — из схемы:**

* **Файл.** `file{id, size, expected_size, local: localFile, remote: remoteFile}`.
  `localFile{path, can_be_downloaded, can_be_deleted, is_downloading_active,
  is_downloading_completed, download_offset, downloaded_prefix_size,
  downloaded_size}` — `path` это путь на диске.
* **Миниатюры фото.** `photo{minithumbnail, sizes: vector<photoSize>}`;
  `photoSize{type, photo: file, width, height}`, где `type` — `thumbnail`/
  `small`/`big`/`xbig`/`xxbig`; `minithumbnail{width, height, data: bytes}` —
  встроенные байты прямо в JSON.
* **Видео.** `messageVideo{video, alternative_videos, storyboards, cover: photo}`;
  `video{duration, width, height, file_name, mime_type, supports_streaming,
  thumbnail, video: file}`.
* **Голосовые.** `messageAudio{audio}` и `voiceNote{duration, waveform: bytes,
  mime_type, speech_recognition_result, voice: file}` — `waveform` приходит
  как base64-байты, то есть волну можно рисовать без файла.
* **Видеокружки.** `messageVideoNote{video_note: videoNote, is_viewed}`;
  `videoNote{duration, waveform: bytes, length, minithumbnail, thumbnail,
  video: file}`.
* **Стикеры.** `sticker{id, set_id, width, height, emoji, format: StickerFormat,
  thumbnail, sticker: file}`; форматы превью `thumbnailFormat`:
  jpeg, gif, mpeg4, png, **tgs**, **webm**, webp. Пакеты — `getStickerSet{set_id}`.
* **Скачивание.** `downloadFile{file_id, priority, offset, limit, synchronous}`
  → `File`; `getRemoteFile{remote_file_id, file_type}` → `File`;
  `cancelDownloadFile{file_id, only_if_pending}`.
* **Отправка.** `inputMessageText`, `inputMessagePhoto`, `inputMessageVideo`,
  `inputMessageAudio`, `inputMessageDocument`, `inputMessageVoiceNote`,
  `inputMessageVideoNote`, `inputMessageAnimation`, `inputMessageSticker`;
  файлы — `inputFileLocal{path}` или `inputFileRemote{id}`.

### 5.2 Стратегия передачи модулю

| Категория | Способ | Обоснование |
| --- | --- | --- |
| Мини-превью, `minithumbnail`, `photoSize` мелкие | **base64 прямо в IPC** | TDLib сам отдаёт `minithumbnail` встроенными байтами; `bytes` в JSON — это base64 по правилам td_json_client |
| Превью покрупнее (`thumbnail`, `photoSize` > 1 МБ) | **файл в `files_directory`, модулю путь** | Байты в IPC ломают лимит ответа и память процесса |
| Крупные файлы, видео, документы | **файл, модулю путь + метаданные** | IPC несёт только имя, размер, mime, размеры в пикселях |
| Голосовые | файл + `waveform` (base64) | Волна рисуется сразу, звук — файлом |
| Видеокружки | файл + `is_viewed` | Тот же путь, что у видео |

**Потоковое воспроизведение видео.** Факт: TDLib не отдаёт HTTP-ссылку наружу —
он качает сам, причём `video.supports_streaming` и параметры
`downloadFile{offset, limit, priority}` позволяют качать частями. Варианты:

* **(а) Скачать целиком** в `files_directory`, отдать модулю путь. Просто, но
  файл целиком занимает место и пользователь ждёт конца загрузки.
* **(б) Качать с приоритетом и отдавать растущий файл**: `downloadFile` с
  `priority` пишет в локальный файл TDLib, IPC-обновления
  `updateFileDownload` сообщают о прогрессе, модуль играет уже скачанную
  часть. Ближе к потоку, требует событий прогресса и аккуратной работы с
  «файл ещё растёт».

**Рекомендация для v1 — (а) с честным прогрессом**: сначала полная загрузка с
событиями `fileProgress`, воспроизведение — из локального пути через
`file://`/медиа-конвейер ядра. Вариант (б) — кандидат на фазу 2, если
пользовательская ценность потока подтвердится.

### 5.3 Кэш и очистка

* Файлы живут в `files_directory` (каталог данных приложения) — то есть
  удаляются вместе с удалением модуля.
* **Факт:** в API есть `getStorageStatistics{chat_limit}`,
  `getStorageStatisticsFast` (возвращает `files_size`, `file_count`,
  `database_size`, `log_size`) и `optimizeStorage{size, ttl, count,
  immunity_delay, file_types, chat_ids, exclude_chat_ids}` — это готовый
  механизм приведения кэша к заданному размеру.
* **Рекомендация:** `tdlib_optimize_storage` с лимитом (например, 512 МБ) по
  кнопке в настройках модуля и автоматически при нехватке места; журнал
  TDLib — свой каталог с ротацией.

---

## Этап 6. Оценка ресурсов

### 6.1 Что известно фактически

* **Факт.** Размер памяти и диска измеряется штатно: `getStorageStatisticsFast`
  возвращает `database_size_`, `files_size_`, `file_count_`, `log_size_`
  ([документация класса](https://core.telegram.org/tdlib/docs/classtd_1_1td__api_1_1storage_statistics_fast.html)).
* **Факт.** Мейнтейнер TDLib (levlam) в [issue #2516](https://github.com/tdlib/td/issues/2516)
  на вопрос «как уменьшить RAM» отвечает: «Make sure that all databases are
  enabled. If they are, then you can't decrease RAM usage more». То есть RAM
  масштабируется от включённых баз (`use_message_database`,
  `use_chat_info_database`, `use_file_database`).
* **Факт.** В [issue #2807](https://github.com/tdlib/td/issues/2807) владелец
  100 клиентов показывает, что нативная память процесса растёт, а heap занимает
  лишь около 10 % нативной памяти: память TDLib — нативная, и в «куче» Rust её
  не видно.
* **Факт.** Форк [TDLight](https://git.ignuranza.net/tdlight-team/tdlight)
  документирует, что RAM снижают отключением мини-превью, имён файлов и
  непрочитанных уведомлений, и добавляет метод `GetMemoryStatistics`.
  В апстриме TDLib аналога нет.

### 6.2 Чего я не смог измерить

**Честно:** публичного канонического числа «RAM в покое / CPU при первой
синхронизации / размер БД для типичного аккаунта» в найденных источниках нет,
а собрать и запустить TDLib в этом окружении не получилось: нет CMake и vcpkg
(winget есть, но это установка системного софта и нужно согласие
пользователя). Поэтому ниже — **оценки, а не факты**, и они обязаны быть
проверены локальным замером до того, как брать TDLib в работу.

| Показатель | Оценка | На чём основана оценка |
| --- | --- | --- |
| RAM в покое, синхронизированная БД | 100–300 МБ | Мейнтейнер: RAM нельзя снизить ниже кэша БД; крейт-подобные клиенты TDLib держат столько же |
| RAM при активной загрузке медиа | до 500 МБ–1 ГБ | Кэш мини-превью и файлов в RAM (то же, что у TDLight) |
| Размер БД на диске | 100 МБ – 1 ГБ на аккаунт | Зависит от числа чатов и глубины истории; точный размер даёт `getStorageStatisticsFast` |
| CPU при первой синхронизации | единицы секунд на телефоне, десятки на десктопе | Сетевая стоимость, а не вычисления |
| Размер DLL | 25–33 МБ (факт, см. 1.2) | Замерено по дистрибутивам |

### 6.3 Как измерить правильно

Методика на этапе реализации (обязательный шаг, а не опция):

1. Собрать `tdjson.dll` или взять готовый, положить рядом с exe.
2. Запустить тестовый консольный клиент (пример `example/console` из репозитория
   TDLib) с `database_directory` в отдельном каталоге.
3. Пройти авторизацию, дать синхронизации 10 минут.
4. Замерить процесс через `GetProcessMemoryInfo` — в проекте уже есть обёртка
   (`core/diagnostics.rs`), но она меряет **свой** процесс, поэтому для TDLib
   нужен отдельный замер либо запуск клиента в том же процессе.
5. Снять `getStorageStatisticsFast` и `getStorageStatistics`.

**Отдельно про наш замер:** память TDLib нативная, поэтому в `treePrivate`
приложения она видна, а в «heap» — нет. Значит, цифры `npm run measure` после
интеграции надо читать вместе с отдельным замером процесса.

---

## Этап 7. Риски и блокеры

| Риск | Вероятность | Влияние | Факт / обоснование |
| --- | --- | --- | --- |
| **Установщик вырастет с 3,3 МБ до 35–45 МБ** | высокая | среднее | tdjson.dll 25–33 МБ (факт) + libcrypto/libssl ~8 МБ + zlib1.dll ~0,1 МБ; плюс модуль `.ehub` |
| **Новый сетевой слой в ядре** | высокая | высокое | Модули по контракту не имеют сети; TDLib требует собственного клиента с сетью и БД, живущего в ядре. Это меняет модель изоляции, а не добавляет деталь |
| **FFI без защиты от паник** | средняя | высокое | Любой краш внутри TDLib уносит процесс приложения; указатель `td_receive` живёт только до следующего вызова |
| **Установка тулчейна (CMake/vcpkg/OpenSSL)** | высокая | среднее | На машине CMake и vcpkg отсутствуют; winget доступен, но это установка системного софта |
| **Чужие бинарники как зависимость** | средняя | среднее | Готовые сборки лежат в npm/NuGet/релизах; целостность подтверждается только чужим sha256, обновление — мимо нашего контура |
| **Юридическая чистота** | низкая | низкое | BSL 1.0 + Apache-2.0 + zlib — все совместимы; нужен NOTICE об авторских правах TDLib и OpenSSL |
| **Поведение при отзыве разрешения** | средняя | среднее | Право можно отозвать на лету, но клиент TDLib в ядре продолжит работать: нужно уметь останавливать клиент и закрывать сессию |
| **Утечка данных через кэш файлов** | низкая | высокое | Файлы и БД лежат в каталоге данных; удаление модуля обязано чистить и то, и другое |
| **Рост сроков** | высокая | высокое | 11–18 итераций агента (этап 8) против 3–5 итераций у варианта «Telethon в подпроцессе» |

### 7.1 Что не получится реализовать в v1

* **Видеозвонки.** Факт: в схеме `td_api.tl` есть типы `callState`,
  `callServer`, `callId`, `callDiscardReason`, но **нет ни одной call-функции**
  (ни `createCall`, ни `acceptCall`) — звонки через TDLib не делаются.
* **Трансляции (live) и подарки в реальном времени** — нет соответствующих
  методов.
* **Секретные чаты.** Факт: в схеме есть `chatTypeSecret`,
  `secretChatState*`, параметр `use_secret_chats` и отдельный
  `secret_api.tl` в репозитории. Но доступность Secret API на стороне
  Telegram надо проверять отдельно, обещать его в v1 нельзя.
* **Реакции, темы форумов, Premium-функции** — либо требуют отдельной работы,
  либо платной подписки пользователя.
* **Синхронизация контактов и чатов «из ничего»** — `loadChats` требует
  явного вызова, список не «приезжает сам».

---

## Этап 8. План реализации

Итерация агента — одна законченная порция работы с проверяемым результатом.
Оценки — **оценки**, не обещания.

| # | Этап | Итераций | Зависит от | Критерий готовности |
| --- | --- | --- | --- | --- |
| 1 | Подготовка: решение «своя сборка или prebuilt», CMake/vcpkg/OpenSSL, проверка лицензий, NOTICE | 0,5–1 | — | Есть `tdjson.dll` x64 известного происхождения с зафиксированным sha256; лицензии закрыты |
| 2 | Сборка или приёмка бинарника + тестовый консольный клиент + **замеры ресурсов** | 1–2 | 1 | Получены реальные RAM/CPU/размер БД на этой машине; замер повторяем |
| 3 | Ядро: FFI-слой, клиент в отдельном потоке, маршрутизация обновлений, `setTdlibParameters` с каталогом данных | 1–2 | 2 | Ядро создаёт клиента, принимает обновления, пишет в журнал; `close` при выходе |
| 4 | Право `telegram:tdlib` + матрица разрешений + IPC-команды авторизации (статус, код, пароль, выход) | 1 | 3 | Вход по коду и 2FA проходит из UI хаба |
| 5 | Скелет модуля: `manifest.json`, wasm, расширение `hub-sdk`, экран логина | 1–2 | 4 | Модуль показывает состояние авторизации и запрашивает код |
| 6 | IPC-функции данных: `getMe`, `getChats`, `getMessages`, `sendMessage` + подписка на push | 1–2 | 5 | Список чатов и лента работают на реальном аккаунте |
| 7 | UI v1: список чатов, лента сообщений, ввод текста, статусы доставки | 2–3 | 6 | Переписка в модуле работает, ввод и отправка без перезагрузки |
| 8 | Медиа: миниатюры, отправка и загрузка файлов, голосовые, кружки | 2–3 | 7 | Фото, файлы, голос и кружок отображаются и отправляются |
| 9 | Push: буфер при закрытом модуле, синхронизация, реконнект, `updateConnectionState` | 1–2 | 6 | Сообщения приходят и при закрытом интерфейсе |
| 10 | Стикеры, GIF, реакции — по остаточному бюджету | 1 | 8 | Стикеры отображаются, реакции отправляются |

**Итого: 11–18 итераций** на полноценный v1 (этапы 1–8 — обязательные, 9–10 —
по ситуации). До этапа 5 ничего не видно снаружи, кроме работающего логина.

### 8.1 Сравнение с альтернативой «Telethon в подпроцессе»

| Критерий | TDLib в ядре | Telethon (Python-подпроцесс) | Rust MTProto (`grammers-client`) |
| --- | --- | --- | --- |
| Размер поставки | +25–45 МБ (DLL + OpenSSL + zlib) | +15–30 МБ (Python + пакеты) | +1–3 МБ |
| Локальная БД и история | есть, синхронизация из коробки | нет, история подгружается с сервера | можно, но писать самому |
| Новый сетевой слой в ядре | да | нет (сеть в подпроцессе, но это тоже новый процесс) | да |
| Модель изоляции | ломается (клиент в ядре) | не ломается, но появляется подпроцесс с теми же правами | ломается так же |
| Модель разрешений | своя, перечень операций | протокол надо описать заново | то же |
| Зрелость API | официальный, документированный | официальный, но Python | меньше пользователей, меньше примеров |

### 8.2 Третий вариант: TDLib в отдельном процессе (sidecar)

Отдельно стоит рассмотреть схему, которая снимает обе главные претензии к
TDLib. TDLib — библиотека, а не программа, поэтому её владельцем может быть
не ядро, а отдельный процесс-помощник: тонкий Rust-бинарник, который грузит
`tdjson.dll`, держит клиента TDLib и говорит с ядром через stdin/stdout
(JSON построчно — ровно тот же примитив, что уже используется между модулем и
ядром).

| Свойство | TDLib в ядре | TDLib в sidecar-процессе | Telethon в подпроцессе |
| --- | --- | --- | --- |
| RAM приложения | растёт на 100–300 МБ (оценка) | не растёт — память в помощнике | не растёт — память в Python |
| Размер поставки | +35–45 МБ | +35–45 МБ (+ сам помощник) | +15–30 МБ |
| Локальная БД и синхронизация | есть | есть | нет |
| Изоляция ядра | клиент с сетью живёт в ядре | ядро видит только узкий IPC-протокол | то же |
| Доверие | помощник — процесс приложения, те же права | то же, но его можно перезапустить | то же |
| Сложность | ниже всех | средняя (нужен протокол и его отладка) | ниже всех |

**Рекомендация по выбору (для решения владельца):** TDLib — единственный
вариант, который даёт готовую локальную базу, синхронизацию, кэш файлов и
официально документированный API. По фактам замеров главная цена — не размер
бинарника, а память: хаб сейчас живёт в пределах 15–30 МБ рабочей памяти, а
оценка TDLib в простое — 100–300 МБ.

* **Если RAM в ядре приемлем** — TDLib в ядре как привилегированная служба
  `telegram`: минимум работы, максимум функций.
* **Если RAM в ядре неприемлем, а локальная БД нужна** — TDLib в
  sidecar-процессе: та же функциональность, но память и DLL живут в
  отдельном процессе, а ядро говорит с ним узким IPC.
* **Если нужен минимальный поставщик** — Telethon (или Rust MTProto) в
  подпроцессе: модель изоляции ядра не трогается, но локальной БД и офлайн-истории
  не будет, а Python-рантайм попадает в поставку.

Отказ от Telegram вообще — вариант, который стоит держать в голове: он снимает
все риски этапов 4–8 ценой отказа от мессенджера как функции хаба.

---

## Приложение. Что проверено и что нет

**Проверено фактически:** инструкция сборки Windows из официального генератора;
зависимости (OpenSSL, zlib, gperf) и требования компилятора из README TDLib;
лицензия BSL 1.0; отсутствие GitHub Releases у tdlib/td; реальные размеры
`tdjson.dll` из npm-дистрибутивов; полный C-интерфейс `td_json_client` с
правилами потоков и времени жизни указателя; состояния и переходы авторизации;
точные сигнатуры 40+ функций из `td_api.tl`; структуры фото, видео, голоса,
кружков и стикеров; наличие `optimizeStorage` и `getStorageStatisticsFast`;
отсутствие call-функций; состояние Rust-крейтов в crates.io и их лицензии;
наличие MSVC Build Tools 2022 и отсутствие CMake/vcpkg на машине.

**Не проверено:** реальные потребления памяти, CPU и размер БД (нужна сборка и
запуск); поведение TDLib 1.8.71 в связке с нашим Tauri-приложением; размер
установщика после интеграции; поведение при отзыве разрешения на лету.
