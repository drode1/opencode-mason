# opencode-mason

> **Disclaimer.** This is an independent plugin. It is not affiliated with, endorsed by or maintained by the OpenCode project or Anomaly.
>
> **Дисклеймер.** Это независимый плагин. Он не связан с проектом OpenCode и компанией Anomaly, не одобрен и не поддерживается ими.

[English](#english) · [Русский](#русский)

## English

One server plugin for OpenCode V2 and Rune with two tools: `lsp` and `dap`. It uses the tools you already installed with Mason.

### Install

```sh
opencode plugin add 'git+https://github.com/drode1/opencode-mason.git#vX.Y.Z'
```

If you move from the separate plugins, remove `mason-lsp` and `mason-dap` from the config.

### LSP

`lsp` starts a separate headless Neovim for the request and needs a Mason language server for the file type. Supported: Python, Go, Lua, Bash, YAML, JSON, JSONC, TOML, Markdown, Dockerfile and Terraform. See `request.lua` for the commands.

`diagnostics` and `documentSymbol` need only a path inside the project. `hover`, `definition`, `references`, `implementation` and `typeDefinition` also need a line and a column in Unicode characters, starting at one. Example: "Find the definition of the variable in main.py on line 12, column 7". The request checks read permission on the file.

### DAP

Debugging local Python, Go and Bash files needs Neovim, `nvim-dap` in `stdpath("data")/lazy/nvim-dap` and the matching Mason adapter: `debugpy-adapter`, `dlv` or `bash-debug-adapter`. Bash also needs Bash 5 and Node.

Before launch the plugin checks that the path is inside the chat directory, read access and the `shell` and `dap` permissions. Launching runs project code with your user rights; do not pass secrets in `args`. Python comes from `.venv` in the chat root or from `PATH`. For Go the package in the module is run, `_test.go` uses `test` mode. For Bash use paths without spaces or special characters.

Ask the agent to call `dap` with `action: launch`, `path: main.py`, `breakpoints: [12, 15]` (numbered from one), optionally with `args`. In the `stopped` state you can use `stack`, `variables` (for Bash pass `names`, for example `["answer"]`), `next`, `stepIn`, `stepOut`, `continue`; `status` shows the state, `stop` ends the session. A running program returns `running`.

Each chat gets its own headless Neovim; state persists between calls. After 10 idle minutes, when the chat is moved or deleted, or when the plugin unloads, debugging ends. Attaching to other processes and arbitrary expressions are not supported.

### Checks

`npm run check` checks registration, unloading, permissions and the version without Neovim. `npm test` also runs real programs and checks go-to-definition through basedpyright while stopped in the debugger, the stack, stepping and chat isolation. The full test needs the adapters above, Python 3, Go and Bash 5.

### License

MIT, see [LICENSE](LICENSE).

## Русский

Один серверный плагин OpenCode V2 и Rune предоставляет два инструмента: `lsp` и `dap`. Плагин использует уже установленные инструменты Mason.

### Установка

```sh
opencode plugin add 'git+https://github.com/drode1/opencode-mason.git#vX.Y.Z'
```

При переходе с отдельных плагинов уберите из конфигурации `mason-lsp` и `mason-dap`.

### LSP

`lsp` запускает отдельный headless Neovim на время запроса. Нужен языковой сервер Mason для типа файла. Поддерживаются Python, Go, Lua, Bash, YAML, JSON, JSONC, TOML, Markdown, Dockerfile и Terraform. Список команд см. в `request.lua`.

Для `diagnostics` и `documentSymbol` достаточно пути внутри проекта. Для `hover`, `definition`, `references`, `implementation` и `typeDefinition` укажите ещё строку и столбец в символах Unicode, начиная с единицы. Пример: «Найди определение переменной в main.py на строке 12 в столбце 7». Запрос проверяет право чтения файла.

### DAP

Для отладки локальных файлов Python, Go и Bash нужны Neovim, `nvim-dap` в `stdpath("data")/lazy/nvim-dap` и соответствующий адаптер Mason: `debugpy-adapter`, `dlv` или `bash-debug-adapter`. Для Bash нужны Bash 5 и Node.

Перед запуском проверяются путь внутри каталога чата, доступ на чтение и разрешения `shell` и `dap`. Запуск исполняет код проекта с правами пользователя. Не передавайте секреты в `args`. Интерпретатор Python берётся из `.venv` в корне чата или из `PATH`. Для Go в модуле запускается пакет, для `_test.go` используется режим `test`. Для Bash используйте пути без пробелов и спецсимволов.

Попросите агента вызвать `dap` с `action: launch`, `path: main.py`, `breakpoints: [12, 15]`. Нумерация с единицы. При необходимости передайте массив строк `args`. В состоянии `stopped` доступны `stack`, `variables` (для Bash укажите `names`, например `["answer"]`), `next`, `stepIn`, `stepOut`, `continue`. Команда `status` показывает текущее состояние. Если программа продолжает работать, инструмент возвращает `running`. Для завершения вызовите `stop`.

На каждый чат создаётся отдельный headless Neovim. Состояние сохраняется между вызовами. Через 10 минут простоя, при переносе или удалении чата и выгрузке плагина клиент завершает отладку. Подключение к чужим процессам и произвольные выражения не поддерживаются.

### Проверка

`npm run check` проверяет регистрацию, выгрузку, права доступа и версию без Neovim. `npm test` дополнительно запускает реальные программы и проверяет поиск определения через basedpyright во время остановки отладчика, стек, шаги и изоляцию чатов. Для полного теста нужны адаптеры выше, Python 3, Go и Bash 5.

### Лицензия

MIT, см. [LICENSE](LICENSE).

## Screenshots / Скриншоты

![basedpyright сообщает об ошибке reportAssignmentType в строке 0, позиция 13](docs/screenshots/lsp-diagnostics.png)
![Отладчик показывает значение answer до и после выполнения answer += 1](docs/screenshots/dap-breakpoint.png)
