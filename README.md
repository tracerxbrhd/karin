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

Вход через Яндекс ID. Интерфейс на русском и английском, есть светлая и тёмная темы.

## Установка

Готовые сборки Linux x86_64 есть в [GitHub Releases](https://github.com/tracerxbrhd/karin/releases/latest).

- **Flatpak.** Откройте скачанный пакет в менеджере приложений или выполните
  `flatpak install --user ./имя-файла.flatpak`, подставив имя файла. Копии из
  подписанного стабильного канала можно обновлять через меню Karin, менеджер
  приложений или команду `flatpak update --user io.github.tracerxbrhd.Karin`.
  Для системной установки используйте `--system` вместо `--user`.
  [Как проверить канал и перейти на него](docs/BUILDING.md#move-an-existing-bundle-installation-to-the-channel)
- **Native.** Распакуйте архив и запустите `./run-karin` из распакованного каталога.
  [Зависимости и сборка для Fedora](docs/BUILDING.md#fedora-prerequisites) · [Регистрация в меню и открытие ссылок](docs/BUILDING.md#desktop-registration-and-catalog-links)

## Возможности

- «Моя волна», персональные подборки, новые релизы и чарт Яндекс Музыки.
- Поиск, любимые треки, личные плейлисты и «Мои дизлайки».
- Открытие ссылок на треки и альбомы из меню Karin и через зарегистрированную схему `karin-music://`.
- «Сейчас играет» с очередью, похожими треками, текстом и визуализацией. Поиск синхронизированного текста в LRCLIB включается с вашего согласия.
- Выбор качества MP3. Сведения о треке показывают битрейт, когда его удалось определить. Для локального файла значение может быть приблизительным.
- Медиаклавиши через MPRIS, Discord Rich Presence и настройка оформления.

Karin Mini открывается из поддерживаемого системного трея. Если трей передаёт
координаты значка и рабочий стол поддерживает размещение через Layer Shell
или X11/Xwayland, Mini открывается у края экрана. В остальных случаях Mini
открывается как обычное окно. Библиотека GTK4 Layer Shell входит в Flatpak.

## Офлайн

Для первого входа и скачивания музыки нужен интернет. Заранее включите
«Запоминать вход» при доступном защищённом хранилище. В «Мне нравится» и
своих или добавленных плейлистах «Скачать всё» сохраняет доступные треки
в пределах лимита кеша. В разделе «Скачанное» выберите «Доступно офлайн».

Karin восстанавливает обычную очередь и позицию в том же элементе очереди,
если он доступен. Трек, который играл при выходе, продолжится. Если вместо него
выбран другой доступный элемент, воспроизведение ждёт команды. При запуске
без сети Karin показывает сохранённую коллекцию и воспроизводит треки,
которые остаются доступны офлайн. Доступность музыки и текстов зависит
от аккаунта и подписки.

## О проекте

Karin не связан с Яндексом.

Код — [GNU GPL-3.0-or-later](LICENSE). Ссылка на архив соответствующих исходников указана в заметках к выпуску.
[Сборка из исходников](docs/BUILDING.md) · [Архитектура](docs/ARCHITECTURE.md) · [Сторонние лицензии и благодарности](docs/LICENSING.md)
