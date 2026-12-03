---
name: rust-tauri-engineer
description: |
  Разработка ядра и оболочки Project Hub на Rust + Tauri 2: команды IPC, жизненный цикл
  модулей, WASM-песочница, конфигурация, Cargo-зависимости, ошибки сборки.
  Use when the task touches src-tauri/, Cargo.toml, Tauri commands, the plugin host,
  tauri.conf.json or a Rust compile/build error in this repository.
  Triggers on: "команда Tauri", "IPC", "ядро", "Rust", "cargo build", "ошибка компиляции",
  "add a Tauri command", "plugin host", "wasmtime", "собери бэкенд".
  Do NOT use for frontend React/CSS work (use terminal-ui-designer), for studying
  third-party APIs (use api-integration-researcher) or for reviewing finished diffs
  (use code-review-and-testing).
---

# Rust / Tauri 2 инженер

## Назначение

Изменять ядро приложения (`src-tauri/`) корректно: слои, ошибки, IPC-контракт,
зависимости и сборка — без нарушения архитектуры и без деградации производительности.

## Условия активации

Загружать этот Skill, если задача касается:

* `src-tauri/src/core/` — конфиг, события, логирование, состояние, диагностика;
* `src-tauri/src/plugin/` — манифест, разрешения, реестр, WASM-хост, каталог;
* `src-tauri/src/commands/` — IPC-команды для frontend;
* `Cargo.toml`, `tauri.conf.json`, `capabilities/`, `build.rs`;
* ошибок `cargo build` / `cargo clippy` / `cargo test` в этом репозитории.

Не загружать для: вёрстки и стилей (terminal-ui-designer), изучения чужих API
(api-integration-researcher), ревью готового diff (code-review-and-testing).

## Рабочий процесс

1. **Прочитать контекст целиком.** Открыть целевой файл целиком, а не фрагмент:
   `src-tauri/src/lib.rs` (регистрация команд), `core/app.rs` (сборка контекста),
   `plugin/manager.rs` (реестр), `plugin/host.rs` (песочница). Причина: команды
   регистрируются вручную, и новая команда без записи в `generate_handler!` не
   появится во frontend.
2. **Определить слой.** Команда живёт в `commands/`, доменная логика — в `core/` или
   `plugin/`. Логика не кладётся в `commands/`: команды должны быть тонкими.
3. **Проверить версии зависимостей до правки `Cargo.toml`.** Актуальные версии:
   crates.io API (`https://crates.io/api/v1/crates/<crate>/versions?per_page=1`) или
   `cargo search`. Причина: Tauri 2 и wasmtime меняют API между мажорными версиями.
4. **Держать границы слоёв.** IPC-команда не пишет файлы и не ходит в сеть напрямую —
   только через `core`/`plugin`. WASM-хост не знает про UI.
5. **Обрабатывать ошибки.** Любая `?`-ошибка должна быть осмысленной: `AppError`
   с кодом (`io`, `json`, `config`, `plugin`, `wasm`, `not_found`,
   `permission_denied`). Никаких `unwrap()` на пользовательских данных и путях.
6. **Собрать и проверить.** Команды:
   `cargo build` (src-tauri), `cargo clippy -- -D warnings`, `cargo test`.
   Тулчейн в этом окружении: `$env:PATH = 'C:\Users\SystemX\Documents\project_hub\.toolchain\rust\bin;' + $env:PATH`.
7. **Проверить влияние на производительность.** Любая новая фоновая задача, таймер
   или опрос — вопрос «нужен ли он постоянно». Счётчики и логирование не должны
   работать вхолостую.

## Технические ограничения

* Tauri **2.x** API (`tauri::Builder`, `tauri::generate_handler!`, `#[tauri::command]`,
  `capabilities/*.json`). Tauri 3 в проекте не используется.
* Rust edition 2021, MSVC-таргет `x86_64-pc-windows-msvc`.
* **Electron запрещён.**
* Минимум зависимостей: перед добавлением крейта проверить, что он нужен. Для Windows-системных
  вызовов — `windows-sys` с точечными features, а не `winapi`/`sysinfo`.
* `wasmtime` только с features `cranelift`, `runtime`, `std`; `wat`, `component-model`,
  `cache`, `pooling-allocator`, `parallel-compilation` не включать.
* Один WebView на всё приложение. Новый WebView — только с обоснованием.
* Никаких секретов в коде, конфиге и документации: ключи — только через переменные
  окружения или приватные поля ввода.
* Не оставлять критичные пути в виде заглушек: `todo!()`, `unimplemented!()`,
  `Ok(Value::Null)` вместо реального результата — недопустимы.
* PowerShell 5.1 для скриптов: `$env:VAR`, `Join-Path`, без `&&`, без `mkdir -p`.

## Требования к проверке результата

Результат считается готовым, только если:

1. `cargo build` в `src-tauri` завершается без ошибок и предупреждений уровня error.
2. `cargo clippy -- -D warnings` проходит.
3. `cargo test` проходит (для изменённой логики добавлен тест).
4. Новая команда зарегистрирована в `generate_handler!` и вызывается из frontend
   (`src/lib/ipc.ts`), типы совпадают.
5. Изменения поведения подтверждены измерением или запуском, а не только чтением кода.
6. В отчёте перечислено: что изменено, какие команды выполнялись, что осталось непроверенным.

## Формат вывода

Краткий отчёт: изменённые файлы → команды и их результат → остаточные риски.
Без пересказа кода: пользователь читает diff.

## Обработка отказов

* Ошибка компиляции → читать полный текст сообщения, править причину, а не симптом.
* Неизвестный API Tauri/wasmtime → свериться с документацией (api-integration-researcher),
  не по памяти.
* Сборка требует MSVC → проверить `C:\Program Files (x86)\Microsoft Visual Studio\2022\BuildTools`;
  при отсутствии — сообщить, а не обходить линкер.
