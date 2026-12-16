# Зависимости и заимствованные алгоритмы

yamuse 0.3.2 — MIT. Адаптер `stream_probe::build_mp3_url` реализует тот же опубликованный legacy MP3-протокол (MD5 от общей константы, path и nonce), с дополнительной проверкой URL и лимитом XML 64 КиБ. Это позволяет не использовать неограниченное `response.bytes()` внутри yamuse. Алгоритм не расшифровывает DRM, не запрашивает encraw и применяется после подтверждения доступности трека аккаунту. Значения OAuth-токена в него не входят.

Уведомление yamuse:

```text
MIT License

Copyright (c) 2026 flxxxxddd

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```

Symphonia 0.6.1 — MPL-2.0; используются опубликованные crates без изменения их исходников. keyring-core и windows-native-keyring-store 1.1.0 — MIT OR Apache-2.0. Полный аудит и включение лицензий всех транзитивных зависимостей требуется перед распространением приложения.

Manrope — SIL Open Font License 1.1; официальный variable TTF из google/fonts/ofl/manrope. Полный текст лицензии: [assets/fonts/Manrope-OFL.txt](../assets/fonts/Manrope-OFL.txt). Slint и новые аудиозависимости добавлены в manifests; выбор применимой лицензии Slint и общий аудит перед распространением остаются обязательными.

Resampling: rubato 0.16.2 — MIT, realfft 3.5.1 — MIT, rustfft 6.4.1 — MIT OR Apache-2.0. Используется FFT с anti-aliasing вне CPAL callback, с удалением задержки/дренированием хвоста. API: https://docs.rs/rubato/0.16.2/rubato/struct.FftFixedIn.html . Полный транзитивный аудит перед распространением остаётся открытым.

Windows Media в Core использует windows 0.62.2 (MIT OR Apache-2.0). Подход к временной сессии волны и группировке фильтров изучен по [Platter](https://github.com/SnipDev1/platter-yandex-music-client/tree/26b979f9a92cf2aa8a8d25dda45dd28076e244d7). Реализация на Rust и Slint собственная. Код и ресурсы Platter в комплект не входят.

В сборке available-notices.txt содержит доступные тексты лицензий из корневых каталогов зависимостей. В license-inventory.csv отметка ManualReview указывает, где такие файлы не найдены.

image0.25.10 — MIT OR Apache-2.0, уже был в дереве Slint; Core использует только PNG/JPEG для bounded thumbnails. rfd удалён из noir-ui вместе с выбором локального файла.
