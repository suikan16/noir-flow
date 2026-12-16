# Компактный Ruby-плеер — Implementation Plan

> **For agentic workers:** Use superpowers:executing-plans for inline execution. Рутинные решения самостоятельные по AGENTS.md; Git отсутствует.

**Goal:** Более спокойный компактный плеер с отступами/скруглениями, заметной громкостью и единственным оформлением Ruby.
**Architecture:** Существующие Slint компоненты и callbacks. Windows corners через уже используемый winit; Core/audio/IPC не менять.
**Tech Stack:** Rust/Slint1.19.1, winit0.30, Windows11.
**Spec:** `docs/DESIGN_SYSTEM.md`, уточнение «Компактный Ruby-плеер».

## Global Constraints

ponytail full; ui-ux-pro-max запрещён. Без новых ассетов/зависимостей, UI без токенов/PCM. Cargo последовательно/jobs2. Core не перезапускать.

## Review Focus

Минимум900×560 с обеими ширинами панели; отсутствие пересечений metadata/transport; popup не обрезается скруглённым фоном; доступность slider/keyboard/hover; сохранённая Ice не меняет Ruby.

## Task 1: Плеер и фиксированная тема

Files: `ui/app.slint`, `crates/noir-ui/{Cargo.toml,src/main.rs,src/state.rs}`; документация DESIGN_SYSTEM/DECISIONS/Итоги.
Interfaces: прежние audio/volume/seek callbacks; удалить UI Theme work и чтение сохранённой темы, сохранение sidebar оставить.

Дополнение пользователя: декоративная линия после eyebrow во всех вкладках привязана к фактической ширине текста с отступом12px (особенно «Музыкальные истории»), вместо фиксированного x162px.

- [x] Панель96px, поля20px по бокам/16px снизу, radius16px. Только рисунок поместить в clip; ослабить его opacity и наложить Ruby base, controls оставить контрастными.
- [x] Громкость: speaker22px/яркий цвет и подложка; короткий вертикальный NoirSlider с круглым12px thumb и4px track как у seek, без длинной внешней капсулы. Сохранить hover bridge, drag, keyboard и80мс callbacks.
- [x] Удалить выбор тем/загрузку theme из Core; fixed Ruby tokens. Удалить только недостижимый Theme work и адаптировать существующий mailbox test.
- [x] Windows CornerPreference::Round через Slint winit window attributes hook (safe API, feature у noir-ui).
- [x] Проверить fmt/check/test/clippy, собрать release UI отдельно; обновить только UI, осмотреть native1280×800/900×560, громкость/клавиатуру и Ruby. Pure layout проверяется визуально; тесты числовых констант не добавлять.
- [x] Review, тематические решения и текущее состояние обновить по фактическим результатам.

## Выполнение

Ruling: layout/удаление UI тем проверяются native/существующим mailbox test, без тестов констант оформления по ponytail/developer. Git ledger/worktree неприменимы; выполнение в этой папке.

fmt --check и workspace check --offline exit0 (после включения Slint feature lock добавил только существующий backend-winit без новых версий). Независимый static review: introduced issues нет, native pixels/focus/drag оставлены ручному обходу. Pre-existing slider-before-trigger focus order не менялся; unrelated Core/audio не входят в этот UI-срез.

Перед UI-only update: Core PID26164, Paused/queue383/27273мс/volume15/generation26. Sandbox не имеет доступа к live pipe/process, установка/read использовали approved escalated exec; Core не останавливался. Release UI exit0, fmt/check/test/clippy exit0:110 passed/1 ignored, clippy clean. Логи `.research/player-polish-{check,release,tests,clippy}.log`.

Native1280×800/900×560, обе ширины sidebar: панель/фон/окно скруглены, metadata/progress/time/transport раздельны. Ruby после сохранённой Ice, themes отсутствуют; eyebrow collection/playlists/settings без пересечений. Shift+Tab дал focus slider; Up/Down11→12→11; drag11→15→11, bridge speaker→slider сохраняет popup. Общий keyboard/DPI/live EQ не заявлены. Пользователь сам сменил трек/воспроизведение/громкость; финальный Core всё тот же PID26164:Paused/queue383/20763мс/volume11/generation27/error=null/EQoff (`player-polish-live-evidence.json`). Старую позицию/volume не восстанавливать. UI оставлен на плейлистах/900×560/узкая панель; внешнее расширение через drag ограничено Computer Use границами окна, продуктовый resize не менялся.
