# Главный экран и обложки — Implementation Plan

> **For agentic workers:** Use superpowers:executing-plans inline, task by task; no Git/worktree exists. User delegates routine decisions and requests continuous implementation.

**Goal:** Реальные обложки и читаемый главный экран; hover-громкость, live drag volume/seek, без двух карточек и локального выбора файла.
**Architecture:** Core получает/декодирует обложки, UI получает только ограниченный RGBA thumbnail, без URL/credentials. Все обложки выбранной категории загружаются фоном; текущий/видимые треки имеют приоритет. Core хранит bounded disk cache обложек, UI декодирует только недавние/видимые, чтобы весь список не раздувал RAM. Live управления объединяют промежуточные значения, финальное значение подтверждается Core.
**Tech Stack:** Rust/Slint, существующие noir-* crates; image из уже установленных зависимостей для JPEG/PNG.
**Spec:** Новое дополнение в 2026-12-06-native-ui.md и запросы пользователя7 декабря; DESIGN_SYSTEM.md/SECURITY.md.

## Global Constraints

ponytail full; ui-ux-pro-max запрещён. Сохранить сцену/Manrope/4 темы/подсветку текущего трека. Core/UI два процесса; yamuse только noir-yandex. Cargo последовательно/jobs2. Не менять рабочий аудиопоток/вход и не расследовать старый44с обрыв. Игровой режим отменён; ресурсы приняты пользователем.

## Tasks

- [x] Обложки: domain Artwork request/id + RGBA response; Yandex metadata cover refs остаются private, anonymous HTTPS avatars CDN без OAuth/redirect/retry. До256KiB encoded, decoded <=512x512/4MiB, thumbnail128x128PNG в локальном кеше Core; UI получает только локальный путь. Disk cache до512MiB/10000 файлов, RAM UI32 изображений; заранее загрузить ВСЕ обложки категории, с честной ошибкой лимита для превышающих кеш категорий. RED→GREEN: URL allowlist/body bounds, image decode/dimensions, IPC validation/cache.
- [x] UI: удалить FeatureTrack и кнопку/picker Файл из UI, коллекция начинается выше и занимает освободившуюся высоту. Строка60px, обложка44px, title15px/artist12px; нижний плеер выше, title15px и больше места. Pointer hover даёт подсветку и снимает её на leave; click не фиксирует. Keyboard focus остаётся видимым.
- [x] Controls: hover/focus popup volume, сохраняющий hover при переходе к slider. Coalesced live volume/seek с интервалами80/150ms и exact final release, без per-frame requests, без UI busy-lock во время drag; ack старого preview не перезаписывает новый draft. RED→GREEN: latest-value coalescing, final priority, finite/range values, pause/seek acknowledgements.
- [ ] Проверка: targeted crates + потребители, fmt/check/test/clippy по затронутому; native видимые art/новый layout1280x800 и900x560, hover/drag/keyboard. Сохранить очередь/позицию при необходимом обновлении Core; текущую музыку не сбрасывать ради старых smoke. Завершить документацию/Итоги.MD и независимый review при доступности.

## Rulings

Текущий user-approved стиль сохраняется; никаких новых декоративных ассетов. Старый локальный decoder может остаться в backend для тестов, но UI/file picker убирается. Seek во время drag ограничен частотой/одним запросом в работе; точное значение отправляется на release. Optional artwork failure показывает нейтральную миниатюру, без повторного обхода отказов.

Ruling: последнее уточнение пользователя требует preload всех обложек категории, не только видимых. Поэтому RAM-only thumbnails заменяются локальным PNG-кешем Core; сетевые URL не передаются, музыка/credentials в эти файлы не входят. Pointer hover даёт подсветку, leave снимает, click не фиксирует.

Ruling: последняя подтверждённая компоновка — наш стиль; прогресс по центру, Previous/PlayPause/Next под ним; прогресс НЕ на весь бар. Громкость — узкая вертикальная капсула по изображению пользователя. Ориентир размеров CDN:200x200 из документации Yandex Music API (ym.marshal.dev/yandex_music.cover/), локальный thumbnail128x128.

Ruling: добавить круг текущего трека в строке коллекции; пульсация только Playing и видимый UI, на паузе статичный маркер. Пользователь попросил отдельно7 декабря.

## Проверено

Release запущен с восстановлением очереди384/позиции78083мс/volume11. Все385 обложек коллекции реально загружены и показаны; позднее cache425PNG/11947960байт после пользовательских переходов. Исправлен неподдерживаемый размер CDN128→200, локальный128 сохранён; регрессия была RED, затем GREEN. Кнопки под центральным progress, вертикальная капсула, pulse видны/проверены по коду и снимкам. Пользователь сам меняет track/pause/seek/volume в новой версии, управление не перехватывалось. Review исправил stale gesture/context и перекрывающий progress hover-area; финальная геометрия/caches review без блокеров.

- [x] fmt/check/workspace101 tests/1 ignored/clippy; release build и реальная загрузка, source/IPC clean.
- [ ] Полный отдельный keyboard/drag/DPI/min900 native обход не проведён: пользователь активно работает в окне. Не выдавать математический review минимальной геометрии за ручной обход. Не перезапускать музыку/вход ради повторного smoke.

## Передача в новый чат — следующий срез

Пользователь просит новый чат в том же проекте, сначала прочитать только Итоги.MD. Новая задача ещё НЕ реализована: фон панели текущего трека по `docs/references/noir-player-reference-2026-12-07.png`; вертикальная громкость в цветах приложения; icon-only refresh в заметном контексте заголовка. Затем лайки/избранное, добавление треков из общего списка/поиска в плейлист, создание/редактирование плейлистов; далее EQ10 полос/пресеты. Моя волна откладывается. Подробности — новые разделы DESIGN_SYSTEM.md/ROADMAP.md/DECISIONS.md; перед API-мутациями SECURITY.md и необходимые строки API_COMPATIBILITY.md. Никаких массовых лайков/мусорных плейлистов ради smoke и автоматического повтора мутаций с неизвестным результатом.

## Выполнение нового среза7 декабря

- [x] Референс визуально открыт; отдельный imagegen-фон `ui/noir-player-scene.png`, source-clip полосы без полей и UI. Тематическая капсула/refresh у заголовка, основной дизайн сохранён.
- [x] SetLiked/Create/Rename/Add/Remove: UI→Core→yamuse, validation/ownership/current revision/private create/no retries. Fixture create/rename/add и unknown-result latch; live мутаций аккаунта ради smoke не выполняли.
- [x] EQ10/preamp/bypass, peaking filters в реальном CPAL callback, stereo histories/seek reset/20ms transitions/headroom. Built-ins и32 SQLite user presets. RED identity DSP→GREEN spectrum test; callback integration/clipping/storage tests.
- [x] Независимый review: исправления focus/context редактора, сериализация EQ с audio polling, UI block при неизвестном IPC ack. Minor не заявлены.
- [x] После review: fmt/check, workspace110 passed/1 ignored, clippy clean. Release артефакты установлены вручную после Windows exe lock, SHA256 совпадают. Native1280×800/900×560 с узкой панелью; UI→Core EQ двух полос/neutral/bypass, modal disabled background/Tab/Escape/empty title. Подробные границы — Итоги.MD.

Обновление release: первая установка после Stop не смогла заменить ещё заблокированный exe; metadata-снимок был только в памяти и потерялся при завершении PowerShell. Очередь384 и volume13 восстановлены с последним известным визуально BABYLON132443мс, не с точной последней позицией. Скрипт теперь пишет snapshot до Stop/освобождает Process handles; новый restart ради повторного smoke не выполняли. После пользовательских действий и финальной UI-проверки: Paused/queue383/27273мс/volume15/EQoff/error=null. Никаких account mutations агентом ради smoke.

Ruling: требование§7.7 ссылается на DSP-пункт фактического ТЗ§7.5: выполнен запрошенный EQ/пресеты. Остальные эффекты этапа7 (нормализация/crossfade/gapless) не подменяют этот срез. Активный EQ живёт в Core, user presets — на диске; после перезапуска Core активный EQ выключен. Git-скрипты ledger неприменимы, Git отсутствует.
