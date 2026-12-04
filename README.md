<!-- SPDX-License-Identifier: GPL-3.0-or-later -->

<p align="center">
  <img src="resources/branding/karin-banner-montserrat.png" width="1086" alt="Karin, независимый музыкальный клиент для Linux">
</p>

<p align="center">
  <a href="https://github.com/tracerxbrhd/karin/releases/latest"><img src="https://img.shields.io/github/v/release/tracerxbrhd/karin?label=release&amp;style=flat" alt="Release"></a>
  <a href="https://github.com/tracerxbrhd/karin/actions/workflows/ci.yml?query=branch%3Amaster"><img src="https://img.shields.io/github/actions/workflow/status/tracerxbrhd/karin/ci.yml?branch=master&amp;label=CI&amp;style=flat" alt="CI"></a>
  <a href="https://github.com/tracerxbrhd/karin/stargazers"><img src="https://img.shields.io/github/stars/tracerxbrhd/karin?label=stars&amp;style=flat" alt="Stars"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/dynamic/xml?url=https%3A%2F%2Fraw.githubusercontent.com%2Ftracerxbrhd%2Fkarin%2Fmaster%2Fpackaging%2Fio.github.tracerxbrhd.Karin.metainfo.xml&amp;query=%2Fcomponent%2Fproject_license&amp;label=license&amp;color=blue&amp;style=flat" alt="Лицензия"></a>
  <a href="docs/BUILDING.md"><img src="https://img.shields.io/badge/platform-Linux-222222?logo=linux&amp;logoColor=white&amp;style=flat" alt="Linux"></a>
  <a href="#установка"><img src="https://img.shields.io/badge/package-Flatpak-4A90D9?logo=flatpak&amp;logoColor=white&amp;style=flat" alt="Flatpak"></a>
</p>

**Karin — независимый клиент Яндекс Музыки для Linux.**

Вход через Яндекс ID. Интерфейс на русском, есть светлая и тёмная темы.

## Установка

Доступны две сборки для Linux x86_64.

- **[Скачать Flatpak](https://github.com/tracerxbrhd/karin/releases/latest)** — рекомендуемый вариант. Откройте файл `.flatpak` в менеджере приложений или установите его командой `flatpak install --user ./имя-файла.flatpak`. При установке подключается подписанный канал обновлений Karin.
- **[Скачать Native](https://github.com/tracerxbrhd/karin/releases/latest)** — распакуйте архив и запустите `./run-karin`. [Системные зависимости и сборка](docs/BUILDING.md#fedora-prerequisites)

Проверяйте обновления Flatpak в меню Karin. Установку можно также обновить через менеджер приложений или `flatpak update --user io.github.tracerxbrhd.Karin`. Для системной установки укажите `--system`. [Как проверить канал и обновить более раннюю версию](docs/BUILDING.md#move-an-existing-bundle-installation-to-the-channel)

## Возможности

- «Моя волна» на главной и запуск Волны из трека, альбома, плейлиста или «Мне нравится».
- «Что послушать» с персональными подборками, сценариями Волны, новыми релизами и чартом Яндекс Музыки.
- Поиск по каталогу, список любимых треков и редактирование личных плейлистов.
- «Скачать всё» в «Мне нравится» и плейлистах. Сохранённая коллекция открывается без сети, а доступные офлайн треки находятся в «Скачанном». «Мои дизлайки» собраны в отдельном разделе коллекции.
- Экран «Сейчас играет» с очередью, похожими треками, текстом песни и визуализацией звука. Синхронизация текста через LRCLIB включается с вашего согласия.
- Выбор качества MP3 в настройках воспроизведения. Фактический битрейт указан в сведениях о треке, когда его удалось определить.
- Редактирование, перемешивание и повтор обычной очереди. После перезапуска Karin восстанавливает очередь, текущий трек и позицию.
- Karin Mini из трея, медиаклавиши, MPRIS и Discord Rich Presence.
- Персонализация акцента, фона «Сейчас играет», навигации и плотности интерфейса.

Для первого входа и скачивания музыки нужен интернет. Доступность треков и текстов зависит от аккаунта и подписки.

## О проекте

Karin не связан с Яндексом.

Код — [GNU GPL-3.0-or-later](LICENSE). Полные исходники каждой сборки доступны по ссылке в заметках к выпуску.
[Сборка из исходников](docs/BUILDING.md) · [Архитектура](docs/ARCHITECTURE.md) · [Сторонние лицензии и благодарности](docs/LICENSING.md)
