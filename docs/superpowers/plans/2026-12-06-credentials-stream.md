# Сохранение входа и проверка MP3

> **For agentic workers:** Use superpowers:executing-plans. Пользователь поручил продолжать без остановок по ТЗ, уточнять только недостающие решения. Реализация выполняется в текущей папке, Git-репозитория нет.

**Goal:** Подтвердить разрешённый MP3-поток и сохранять проверенный вход в Windows Credential Manager.

**Architecture:** `noir-windows` содержит безопасный адаптер нативного хранилища. `noir-audio` декодирует ограниченный образец через Symphonia. `noir-yandex` использует существующий metadata probe и отдельный клиент без OAuth для XML/CDN. CLI соединяет эти части; токен не попадает в отчёт, файлы и аргументы.

**Tech Stack:** Rust Stable/MSVC, windows-native-keyring-store 1.1.0 + keyring-core 1.1.0, Symphonia 0.6.1 (минимальные features). Windows store требует Rust 1.88; повышается ранее выбранный минимум Workspace с 1.85 до 1.88, установленный Rust 1.100.1 подходит.

**Spec:** ../../TECHNICAL_SPEC.md, разделы 6.4, 7, 18, 22–23; уточнения пользователя в AGENTS.md.

## Global Constraints

- Без plaintext-токенов, браузерных cookies, DRM/encraw, подписанных HMAC-методов lyrics/get-file-info и обхода 403.
- MP3 direct_link разрешён решением пользователя: безопасный стандартный механизм библиотеки, не постоянное скачивание музыки.
- OAuth только к музыкальному API; XML/CDN через отдельный tokenless client, redirect отключён, URL только HTTPS и домены CDN Яндекса.
- Probe использует до 512 КиБ аудиоданных, не сохраняет музыку на диск, не объявляет sample decode полноценным воспроизведением/seek.
- Credentials — persistence Local, namespace только NoirFlow, не перечислять и не затрагивать чужие записи.

## Review Focus

- Ошибка/отказ хранилища не превращается в «вход сохранён» и не раскрывает секрет.
- Невалидный новый вход не заменяет ранее сохранённый.
- XML/CDN не получает OAuth; редиректы и неизвестные host не вызываются.
- Пустые/большие/неаудио ответы и неверный Range не объявляются рабочим потоком.
- Файловые/сетевые ошибки показывают статические сообщения, подписанные URL не логируются.

## Task 1: Credential Manager

Files: Cargo.toml, crates/noir-windows/{Cargo.toml,src/lib.rs}, crates/noir-yandex/src/device_auth.rs, tools/api-probe/{Cargo.toml,src/main.rs,tests/cli.rs}.

Interfaces: `TokenStore::yandex()`, `load() -> Result<Option<String>, StoreError>`, `save(&str)`, `delete()`. Device Flow вызывает callback сохранения только после подтверждения доступа. CLI: `--saved-auth` явно читает сохранённый вход, `--logout` удаляет только его, Device Flow сохраняет проверенный токен.

- [x] RED: проверка пустого/слишком большого токена и CLI-конфликты без доступа к production store.
- [x] Реализация, GREEN, полный набор тестов. Native roundtrip — отдельный ignored тест, проверенный с фиктивным секретом в уникальном namespace и Local persistence. Он является native characterization check, не заявляется как наблюдённый RED→GREEN.

## Task 2: Ограниченный decode и поток

Files: crates/noir-audio/{Cargo.toml,src/lib.rs}, crates/noir-yandex/src/stream_probe.rs, существующий probe.rs/tests.

Interfaces: `decode_sample(Vec<u8>, hint) -> DecodeSummary { codec, sample_rate, channels, decoded_frames }`; внутренний `probe_mp3` возвращает безопасный текст результата и использует совместимый bounded legacy resolver с tokenless client.

- [x] RED: правильный WAV-образец/повреждённые данные/лимит размера; fake CDN проверяет отсутствие токена, ограничение чтения, отказ на redirect/неподходящий URL.
- [x] Реализация: разрешённый non-preview MP3, Range, bounded read, реальное декодирование, статический отчёт.
- [x] fmt/check/test/clippy, native roundtrip, реальный Device Flow с сохранением, затем повторный запуск с --saved-auth без браузера.

## Task 3: Дальнейшая основа

- [x] Обновить API_COMPATIBILITY, Итоги.MD и архитектуру проверенными результатами.
- [ ] Перенесено в новый чат по явной просьбе пользователя: этапы 1–3 — Domain/Provider/Core/SQLite/Slint, локальный звук, независимый UI через Named Pipes. Поток уже проверен; текущая точка остановки перед интерфейсом.

## Итог и решения

28 обычных тестов проходят, native roundtrip отдельно прошёл, один native-тест по умолчанию ignored. Реальный токен сохранён и прочитан без нового входа. Live MP3: 524288 байт, 44100 Гц, 2 канала, 44928 PCM-кадров, Range подтверждён, код выхода 0.

Ruling: библиотечный direct_link заменён совместимым bounded resolver (XML 64 КиБ), так как upstream читает XML без лимита. Алгоритм/лицензия сохранены и атрибутированы в THIRD_PARTY.md. Цена — поддержка ограниченного XML-подмножества; неизвестная структура откажет безопасно.

Review: существенные замечания по лимиту XML, фактическому кодеку и overflow 206 исправлены с регрессионными тестами. При live-проверке выявлен пустой HTTP/2 end frame; точная граница 512 КиБ воспроизведена тестом RED, исправление прошло GREEN и live. Мелкие замечания о callback coverage и cleanup native fake-test записаны в KNOWN_ISSUES и Итоги.MD. Повторный review не выполнялся.
