# Версии и GitHub

Репозиторий: https://github.com/suikan16/noir-flow. Локальная ветка — main.

Единственный источник номера версии — `[workspace.package].version` в Cargo.toml. Все crates наследуют его; Windows ProductVersion/FileVersion и каталог `dist/<version>/Noir Flow.exe` формируются из него автоматически. Изменения записываются в CHANGELOG.md. PATCH — исправления, MINOR — новые возможности до 1.0; несовместимые изменения требуют отдельной оценки.

После правки версии обновить Cargo.lock через `cargo check --workspace`, проверить fmt/test/clippy. Версию меняем на границе готового блока, а не для каждого незавершённого сохранения файла. История отдельных изменений будет в коммитах. Коммиты, теги `vX.Y.Z`, push и GitHub Releases — только по прямому запросу пользователя. Никаких автоматических коммитов и отправок.

Проверки GitHub Actions стартуют после отправки main или pull request. Ручной Windows workflow дополнительно собирает EXE и SHA256SUMS в artifact; публичный Release автоматически не создаётся. Actions закреплены на полные SHA, права только contents:read; credentials checkout не сохраняются. Локально запуск сборки: `./tools/build-app.ps1`.

В Git входят исходники, Cargo.lock, ресурсы и документация. Не входят target, incremental, .cargo-home, .research, dist, установленный плеер, Data, базы, отчёты, архивы, ярлыки и credentials. Секреты и профиль пользователя не нужны для CI. Первый commit/push выполнен по прямому запросу владельца на публикацию v0.2.0. Любые следующие коммиты и отправки по-прежнему требуют его прямого запроса.
