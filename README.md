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

Интерфейс на GTK4 и Libadwaita доступен на русском, со светлой и тёмной темами.

## Возможности

- **Главная и «Моя волна».** Выбирайте варианты Волны из карусели с настройками Яндекс Музыки. Откройте «Сейчас играет» кликом по карточке текущего трека или смените трек свайпом влево или вправо.
- **Коллекция и поиск.** Любимые треки и плейлисты собраны вместе. Есть отдельные списки, редактирование личных плейлистов и поиск по трекам, альбомам, исполнителям и плейлистам.
- **«Сейчас играет».** В расширенном плеере виден источник воспроизведения, доступны сведения о треке, похожие композиции и текст. Синхронизация через LRCLIB включается с вашего согласия.
- **Очередь и громкость.** Обычную очередь можно редактировать, перемешивать и повторять. После перезапуска Karin восстанавливает эту очередь, текущий трек, позицию, состояние воспроизведения и громкость. Ползунок открывается по клику на значок громкости, колесо меняет уровень.
- **Karin Mini и рабочий стол.** Мини-плеер открывается из системного трея. В настройках можно включить сворачивание в трей при закрытии окна. Воспроизведением также можно управлять медиаклавишами, сочетаниями клавиш и через MPRIS.
- **Ссылки и Discord.** Публичные ссылки можно копировать, а поддерживаемые ссылки Яндекс Музыки на треки и альбомы — открывать в Karin через меню или `Ctrl+O`. В настройках можно включить Discord Rich Presence, а в меню — скрыть активность до выхода из приложения.
- **Кеш музыки и обложек** помогает повторно использовать данные при актуальном доступе к сервису.

## Установка

Доступны две сборки для Linux x86_64.

- **[Скачать Flatpak](https://github.com/tracerxbrhd/karin/releases/latest)** — рекомендуемый вариант. Откройте файл `.flatpak` в менеджере приложений или установите его командой `flatpak install --user ./имя-файла.flatpak`. Установщик подключает подписанный канал обновлений Karin.
- **[Скачать Native](https://github.com/tracerxbrhd/karin/releases/latest)** — распакуйте архив и запустите `./run-karin`. [Системные зависимости и сборка](docs/BUILDING.md#fedora-prerequisites)

Для обновления Flatpak можно использовать менеджер приложений или `flatpak update --user io.github.tracerxbrhd.Karin`. Для системной установки укажите `--system`. [Как проверить канал и обновить более раннюю версию](docs/BUILDING.md#move-an-existing-bundle-installation-to-the-channel)

Ссылка на полные исходники каждой сборки находится в заметках к её выпуску.

Для музыки нужен доступ к Яндекс Музыке. Доступность композиций и текстов зависит
от сервиса, аккаунта и подписки. Полноценный автономный режим не поддерживается.

## О проекте

Karin не связан с Яндексом.
Условия использования OAuth/API и публичного распространения интеграции ещё уточняются.

Код — [GNU GPL-3.0-or-later](LICENSE).
[Сборка из исходников](docs/BUILDING.md) · [Архитектура](docs/ARCHITECTURE.md) · [Сторонние лицензии и благодарности](docs/LICENSING.md)
