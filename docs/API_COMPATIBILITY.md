# Фактически проверенный API

Дата исследования: 6 декабря 2026, Asia/Novosibirsk. Матрица объединяет реальный probe текущего аккаунта и отдельные проверки Core/CPAL; граница каждого факта указана в строке. Старый probe — [API_PROBE_LAST_RUN.md](API_PROBE_LAST_RUN.md), текущий прогресс — Итоги.MD.

| Возможность | Статус | Граница факта |
|---|---|---|
| Яндекс ID | Работает по данным пользователя | Не подтверждает доступ к Музыке |
| Собственные OAuth-приложения → music | Недоступен по данным пользователя | Ранее403, эксперимент не повторять |
| Стандартный Device Flow yamuse | Работает | Пользователь разрешил механизм и подтвердил вход |
| Device Flow со своим client_id | Требует проверки | Допуск не установлен |
| Сохранение/чтение входа | Работает | Windows native store; повтор без браузера |
| Музыкальный профиль и положительный UID | Работает | Личные значения не сохранялись |
| Признак Plus | Работает | Не доказывает право на каждый формат/трек |
| Избранное, список плейлистов | Работает; C2-фикс 16 декабря | Для списка оценок разбираются id или track.id; отдельная нечитаемая запись пропускается, ошибки сети/доступа и неизвестная структура всего ответа не маскируются. Список и поиск плейлистов разбирают записи по одной и пропускают нечитаемую; чтение треков плейлиста не роняет страницу из-за одной ссылки, мутации остаются строгими. Числовой albumId проверен на fixture. A1 — профиль, C1 — структура оценок, C3 — данные треков |
| Like/unlike, create/rename playlist, add/remove track | Реализованы, live ещё не проверены | UI→IPC→Core→yamuse; локальные fixtures, без пробных изменений аккаунта; current revision/ownership/no retries |
| Поиск треков | Работает | Первая страница старого probe; новый adapter page-size не проверен live |
| Общий поиск: треки/альбомы/исполнители/плейлисты | Проверен live 8 декабря | Один общий запрос вернул все четыре типа; отдельный поиск исполнителей также проверен. Не доказывает все страницы/запросы |
| Страница альбома | Проверена live 8 декабря | Метаданные и треки одного альбома; не все релизы |
| Artwork альбомов/исполнителей | Проверен live 8 декабря | Анонимные фиксированные thumbnails: album8149 bytes/artist8669 bytes; URL не логировались. .research/entity-artwork-live.log |
| Artwork плейлистов | Проверен live17 декабря | По последнему запросу — обложка первого трека. Read-only:3 изображения, min edge400px; без изменений аккаунта и вывода URL/ID. `.research/bass-cover-live.log` |
| Сохранённые альбомы/исполнители | Проверены live 8 декабря после исправления | Запись liked album может содержать только ID: недостающие metadata разрешаются через albums порциями40, без треков. Live:2 альбома/10 исполнителей; .research/saved-catalog-fixed-live.log. Fixture ID-only/некорректных metadata/no retry/pagination: saved-album-final-tests.log. Raw/credentials не сохранялись |
| Удаление собственного плейлиста | Fixture, без live-мутации | Ownership до POST; «ok» подтверждает, unknown ack блокирует повтор. Отдельное подтверждение UI, без серверной revision (endpoint её не принимает). Доказательства: .research/delete-playlist-*.log |
| Описание собственного плейлиста | Fixture, без live-мутации | Один set_playlist_description POST yamuse, owner проверен до сети; точный kind/description в ack, unknown/missing ack latch без retry. Endpoint без revision. Unicode/clear/control/wire и старый Core покрыты; .research/playlist-description-*.log. Native и live не подтверждены |
| Перестановка вхождения плейлиста | Fixture, без live-мутации | Один diff delete+insert через change_playlist; expected revision/index/ID и исходный albumId. Fixture вверх/вниз среди дублей, stale revision/position, отсутствие albumId, invalid ack/no retry. Native drag и live не подтверждены; .research/playlist-move-*.log |
| Сохранить альбом / подписаться на исполнителя | Fixture, без live-мутации | SetEntitySaved через один likes add/remove POST yamuse. Актуальное typed state из likes GET до10000 ID, без metadata альбомов ради статуса; invalid/unknown ack latch и cache invalidation. .research/entity-saved-*.log; native/live не подтверждены |
| Страница исполнителя | Проверена live после исправления 8 декабря | 10 популярных треков,9 альбомов,10 похожих. Читать только используемые artist/popularTracks/albums/similarArtists: полная yamuse BriefInfo отвергала несовместимые дополнительные поля. Их конкретное имя не сохранялось; raw body/credentials не логировались |
| Метаданные конкретного трека | Работает | Для трека, выбранного probe |
| Download-info MP3 | Работает для проверенного трека | Доступный non-preview вариант; не все форматы |
| Разрешённый MP3-образец/Range/decode | Работает для проверенного трека | Частичный ответ; не полный playback/seek |
| Core → настоящий MP3 → CPAL | Проверено для текущего аккаунта | Один трек целиком до 105 848 мс, пользователь подтвердил звук; переключение из карточки/строки проверено ещё на двух треках |
| MP3 seek и независимость от UI | Проверено в коротком live-сценарии | Pause → seek 60 000 → resume 62 009 мс; UI=0, позиция 82 463→84 493 мс; долгие прогоны/URL recovery впереди |
| FLAC/Lossless | Требует проверки допуска | encraw-путь не вызывается, дешифрования нет |
| Моя волна: dashboard | Работает | Не подтверждает станцию, очередь или feedback |
| Моя волна: станция и продолжение | Экспериментально, проверено на fixtures | GET rotor user:onyourwave, сначала settings2, затем queue по последнему ID. Корректность live проверять отдельно |
| Моя волна, параметры | Экспериментально | GET info, только допустимые restrictions2 с текущим settings2. Один POST settings3 с JSON и положительным result. Проверены запрос с calm/favorite/russian и неоднозначные ответы на локальном сервере. Жанр не заявлен |
| Моя волна, разовый запуск | Экспериментально, только fixtures | POST rotor/session/new с seeds по модели [Platter](https://github.com/SnipDev1/platter-yandex-music-client/blob/26b979f9a92cf2aa8a8d25dda45dd28076e244d7/shared/src/commonMain/kotlin/com/platter/music/domain/model/Models.kt#L98-L110). Продолжение через rotor/session/{id}/tracks с 30 последними ID. Остановка при неизвестной сессии или отсутствии новых треков. Серверный результат и доступность на аккаунте не подтверждены |
| Моя волна, события | Экспериментально, opt-in | radioStarted, trackStarted, trackFinished/skip, batchId при наличии, секунды фактически выведенных кадров. Live не проверено |
| Оценки | Экспериментально | likes/dislikes с проверкой ID, дизлайк отдельно от пропуска. Без живых мутаций в тестах |
| Legacy supplement | Требует проверки текста | Ответ получен, разрешённый непустой текст не подтверждён |
| Синхронизированные lyrics | Требует допустимого метода | Подписанный HMAC-метод не используется |

Текущий разрешённый объём, остановка/credentials/CDN — [SECURITY.md](SECURITY.md). Причины решений и анонимный endpoint-тест — [DECISIONS.md](DECISIONS.md). Порядок методов, модели/параметры и CLI брать из исходников, не поддерживать здесь вторую копию API библиотеки.

Исследовались опубликованные исходники выбранной yamuse: [Device Flow](https://docs.rs/crate/yamuse/0.3.2/source/src/api/device_auth.rs), [transport](https://docs.rs/crate/yamuse/0.3.2/source/src/transport.rs), [errors](https://docs.rs/crate/yamuse/0.3.2/source/src/error.rs). Полный первоначальный разбор сохранён в архиве; версии/features и минимальный Rust сейчас определяют manifests/Cargo.lock.

## LRCLIB — 17 декабря

Альтернативный источник текста: публичный https://lrclib.net/api/get, title/artist/duration, без авторизации. Реальный GET для тестовой записи вернул syncedLyrics (37 строк); учётная запись Яндекса не использовалась. Совпадение названия/исполнителя проверяется без учёта регистра, длительность ±2с. 404 означает отсутствие записи, plainLyrics показывается без синхронизации. Подробные ограничения — SECURITY.md. Это не доступ к signed/HMAC Yandex lyrics и не подтверждение наличия текста для каждой композиции.
