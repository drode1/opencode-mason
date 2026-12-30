# opencode-mason

<p align="center">
  <a href="README.md">English</a> |
  <a href="README_RU.md">Русский</a>
</p>

> **Дисклеймер.** Это независимый плагин. Он не связан с проектом OpenCode и компанией Anomaly, не одобрен и не поддерживается ими.

Один серверный плагин OpenCode V2 и OpenCode предоставляет два инструмента: `lsp` и `dap`. Плагин использует уже установленные инструменты Mason.

Адаптер OpenCode намеренно оставлен тонким. Упакованный исполняемый файл Rust `opencode-mason-sidecar` владеет проверкой запросов, запуском процессов Neovim, LSP-вызовами и состоянием DAP-сессий через построчный stdio-протокол `v1`. Lua-файлы остаются мостом к API Neovim. Runtime пакета ищет бинарь платформы в `dist/sidecar/<platform>-<arch>`; checkout исходников может использовать локальный debug- или release-бинарь Cargo. Собрать его можно командой `npm run bundle`.

## Установка

```sh
opencode plugin add 'git+https://github.com/drode1/opencode-mason.git#vX.Y.Z'
```

При переходе с отдельных плагинов уберите из конфигурации `mason-lsp` и `mason-dap`.

## LSP

`lsp` запускает отдельный headless Neovim на время запроса. Нужен языковой сервер Mason для типа файла. Поддерживаются Python, Go, Lua, Bash, YAML, JSON, JSONC, TOML, Markdown, Dockerfile и Terraform. Список команд см. в `request.lua`.

Для `diagnostics` и `documentSymbol` достаточно пути внутри проекта. Для `hover`, `definition`, `references`, `implementation` и `typeDefinition` укажите ещё строку и столбец в символах Unicode, начиная с единицы. Пример: «Найди определение переменной в main.py на строке 12 в столбце 7». Запрос проверяет право чтения файла.

## DAP

Для отладки локальных файлов Python, Go и Bash нужны Neovim, `nvim-dap` в `stdpath("data")/lazy/nvim-dap` и соответствующий адаптер Mason: `debugpy-adapter`, `dlv` или `bash-debug-adapter`. Для Bash нужны Bash 5 и Node.

Перед запуском проверяются путь внутри каталога чата, доступ на чтение и разрешения `shell` и `dap`. Запуск исполняет код проекта с правами пользователя. Не передавайте секреты в `args`. Интерпретатор Python берётся из `.venv` в корне чата или из `PATH`. Для Go в модуле запускается пакет, для `_test.go` используется режим `test`. Для Bash используйте пути без пробелов и спецсимволов.

Попросите агента вызвать `dap` с `action: launch`, `path: main.py`, `breakpoints: [12, 15]`. Нумерация с единицы. При необходимости передайте массив строк `args`. В состоянии `stopped` доступны `stack`, `variables` (для Bash укажите `names`, например `["answer"]`), `next`, `stepIn`, `stepOut`, `continue`. Команда `status` показывает текущее состояние. Если программа продолжает работать, инструмент возвращает `running`. Для завершения вызовите `stop`.

На каждый чат создаётся отдельный headless Neovim. Состояние сохраняется между вызовами. Через 10 минут простоя, при переносе или удалении чата и выгрузке плагина клиент завершает отладку. Подключение к чужим процессам и произвольные выражения не поддерживаются.

## Проверка

`npm run check` собирает Rust sidecar, проверяет JavaScript-адаптер, Rust-тесты, форматирование, Clippy и метаданные пакета. `npm test` дополнительно запускает реальные программы и проверяет поиск определения через basedpyright во время остановки отладчика, стек, шаги и изоляцию чатов. Для полного теста нужны адаптеры выше, Python 3, Go и Bash 5.
## Лицензия

MIT, см. [LICENSE](LICENSE).

## Скриншоты

OpenCode Desktop с демонстрационными файлами и демо-моделью со сценарием. Вызовы инструментов настоящие; ответ под ними повторяет выбранные значения из их результатов.

![Вызов lsp diagnostics для diagnostics.py: basedpyright сообщает об ошибке reportAssignmentType в строке 0, позиция 13](docs/screenshots/lsp-diagnostics.png)
![Пять вызовов dap для debug.py: answer равен 41 на строке 2 и 42 на строке 3 после next](docs/screenshots/dap-breakpoint.png)
