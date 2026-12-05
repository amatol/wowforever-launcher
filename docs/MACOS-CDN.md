# Нативный клиент macOS из Blizzard CDN

Проверено **19.11.2026** для `wowf` **1.60.1.70959**. Только проверка на
чтение: публичная раздача и код обновления не менялись.

## Что подтверждено

- [Официальные метаданные версий](https://us.version.battle.net/v2/products/wowf/versions)
  указывали BuildConfig `ad887adcf63b8746155dd40e1930b80f`.
  [Метаданные CDN](https://us.version.battle.net/v2/products/wowf/cdns)
  указывают путь `tpr/wow`.
- Цепочка CASC: BuildConfig → install-манифест (путь, размер и CKey
  распакованного файла) → encoding-таблица (CKey → EKey) → объект CDN
  → распаковка BLTE.
- `World of Warcraft.app/Contents/MacOS/World of Warcraft` полностью
  скачан с `us.cdn.blizzard.com` как отдельный BLTE-объект с EKey
  `bc5f8d05ffe43495461f4426131e0e91`. После распаковки получен Mach-O
  с FAT-заголовком, 124 994 208 байт; размер и MD5
  (`516adb029769ba5224cf20ae3201a317`) совпали с install-манифестом.
  SHA-256: `f6b107cb617ef0b68cb3fdd88019342b788f4223f03a2c2190f8a4530810bb3d`.
- `icudt78l.dat` рядом с бинарником тоже полностью скачан и проверен.
  `Info.plist` есть в install-манифесте, но прямой запрос объекта по его
  EKey на проверенном CDN-хосте вернул 404. Поиск в CASC-архивах не
  проводился. Полный `.app` не собран и не запущен.

## Что нужно для обновления

Для чистой установки нужен согласованный комплект `.app`, включая
`Info.plist`, библиотеки и ресурсы, а не только исполняемый файл.
Проверить выдачу остальных объектов через архивные индексы CASC или
получить полный пакет той же сборки из Battle.net для подготовки релиза.
Идентификатор сборки закреплять в нашем манифесте, не брать автоматически
«последний» `wowf`: приложение и `Data` должны быть одной сборки.
Установка пакета и данных из Яндекс Диска должна проверяться на реальном
Mac, включая чистый запуск и обновление существующего клиента.

Прямая загрузка `.app` из Blizzard CDN — отдельный вариант для macOS,
не включённый в действующий режим раздачи. Если сохраняется требование
Yandex-only, проверенный пакет можно готовить из CDN/Battle.net при сборке
релиза, а игрокам отдавать с Яндекс Диска.

## Сборка полного .app 71309 — 05.12.2026

- BuildConfig `666c7832e5a35439957638c4004bca20`, CDNConfig
  `4fd519f688cc64c35a189bcf4f52eb1c`, install-манифест
  `8d6ae886f6df6a554f1e57fa61d8b273`, encoding
  `a5b7930ab6f17061ae40121f7dae05b6`.
- Из install-манифеста выбраны записи `OSX` (EU, без Windows):
  **54 файла**, 220 820 370 байт. 47 файлов совпали с 71139 по MD5;
  изменились 7: основной бинарник, `Info.plist`, `CodeResources`,
  `WowVoiceProxy`, `libdiscord_partner_sdk.dylib`, `libvivoxsdk.dylib`
  и новый `libenvsdk.dylib`.
- Четыре крупных файла скачаны с `data` как отдельные BLTE-объекты.
  Три архивных файла (`CodeResources`, `Info.plist`, `WowVoiceProxy`)
  найдены в data-архиве `66754e2b7a357ad1d9529459159b6655` по EKey
  через `archive index`, извлечены range-запросами и распакованы BLTE.
  Все 54 файла проверены по CKey/MD5 и размеру из install-манифеста.
- Полный набор выложен на нашем сервере:
  `/srv/forever-launcher/files-71309-macos/World of Warcraft.app`.
- Клиентский macOS-манифест: `manifest_macos.json` (`20261205-2`,
  1699 файлов, 51 267 459 554 байта; Data с Яндекса, `.app` и
  `.build.info` с нашего сервера), `client_build_macos.json` с
  `yandex.all_files: false` и overlay из путей `.app`.
- Проверка запуска на реальном Apple M ещё не выполнена.

## Сборка полного .app 71139 — 29.11.2026

- BuildConfig `7a16decda3672d84db0d34d0784fda98`, install-манифест
  `fa5c363109f3e524ea966e39e563956f`, encoding
  `a66dd3b4fc8f564585d0ebe638d777e1`.
- Из install-манифеста выбраны записи `OSX` без `CN` (вариант EU/US/KR/TW):
  **53 файла**, 211 794 770 байт. Это `World of Warcraft.app` с
  универсальным бинарником (x86_64 + arm64), Info.plist, ресурсами и
  helper’ом WowVoiceProxy.
- Часть мелких файлов отсутствует как отдельные объекты CDN. Они найдены
  в архивах по EKey (`archive index`), извлечены range-запросами,
  распакованы BLTE и проверены по CKey/размеру.
- Полный набор выложен на нашем сервере:
  `/srv/forever-launcher/files-71139-macos/World of Warcraft.app`.
  Все 53 файла app и `.build.info` проверены по SHA-256.
- Клиентский macOS-манифест: `manifest_macos.json` (`20261129-2`,
  1678 файлов, 51 175 579 391 байт; Data с Яндекса, `.app` и `.build.info`
  с нашего сервера), `client_build_macos.json` с `yandex.all_files: false`
  и overlay из путей `.app`.
- Проверка запуска на реальном Apple M ещё не выполнена.

## Сборка полного .app 71037 — 28.11.2026

- BuildConfig `0acab1e6aa41b46165d2ca66853b417b`, install-манифест
  `0c77dee94e1a481c07cc561958d9422b`, encoding
  `2f37aed3c2a1449cb2324b318faf18e6`.
- Из install-манифеста выбраны записи `OSX` без `CN` (вариант EU/US/KR/TW):
  **53 файла**, около 203 МБ. Это `World of Warcraft.app` с бинарником,
  Info.plist, ресурсами и helper’ом WowVoiceProxy.
- Часть мелких файлов отсутствует как отдельные объекты CDN. Они найдены
  в архивах по EKey (`archive index`), извлечены range-запросами,
  распакованы BLTE и проверены по CKey/размеру.
- Полный набор выложен на нашем сервере:
  `/srv/forever-launcher/files-71037-macos/World of Warcraft.app`.
  Все 54 файла (включая `.build.info`) проверены по SHA-256.
- Клиентский macOS-манифест: `manifest_macos.json` (Data с Яндекса,
  `.app` и `.build.info` с нашего сервера), `client_build_macos.json`
  с `yandex.all_files: false` и overlay из путей `.app`.
- Проверка запуска на реальном Apple M ещё не выполнена.
