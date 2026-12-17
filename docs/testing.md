# Проверка Mars SSH на Linux

Все команды ниже запускаются из корня проекта без root. Обычный набор
тестов не подключается к удалённым серверам и не требует X11 или Wayland.
Для PTY-тестов нужны локальный Bash и доступ к псевдотерминалам.

## Повторяемые тесты

```sh
cargo test --locked
cargo test --locked --lib reconnect::tests
cargo test --locked --bin mars-ssh headless_gui
```

- Тесты Reconnect используют контролируемые часы. Непредвиденный обрыв
  подтверждённого сеанса допускает пять попыток с паузами 1, 2, 4, 8, 16 с.
  Проверяются отмена, однократное срабатывание таймера и независимость панелей.
  Отказ при первом входе не запускает повторные попытки.
- Тесты GUI вызывают настоящий цикл обновления приложения, подают события
  мыши и клавиатуры, находят кнопки по нарисованным подписям и строят
  графические примитивы egui. Некоторые тесты открывают локальную Bash PTY.
  Они проверяют разделение панелей, Reconnect, локальный черновик, движение
  курсора, Esc, Enter, Stop, отказ от многострочной вставки, альтернативный
  экран и скрытый ввод с искусственным маркером вместо пароля.
- Тест с настоящим SSH пропускается без специально подготовленного
  тестового сервера на 127.0.0.1. Успешный прогон без него не доказывает
  прохождение аутентификации или восстановление реального SSH-сеанса.

## Нативное окно и пакет

Тест egui не проверяет оконный менеджер, драйвер OpenGL и работу буфера
обмена рабочего стола. Чтобы проверить X11 в отдельном виртуальном дисплее,
нужны Xvfb, xauth, xdotool, Mesa с программным рендером и GNU timeout.
Сценарий ставит сборку во временный каталог, не меняет системные пакеты,
не читает пользовательские профили Mars и не подключается к SSH.

```sh
set -eu
cargo build --locked --release
stage=$(mktemp -d)
DESTDIR="$stage" PREFIX=/usr sh packaging/install.sh
test -x "$stage/usr/bin/mars-ssh"
test -s "$stage/usr/share/applications/io.github.mars-ssh.desktop"
test -s "$stage/usr/share/icons/hicolor/scalable/apps/io.github.mars-ssh.svg"
env -u WAYLAND_DISPLAY -u WAYLAND_SOCKET XDG_CONFIG_HOME="$stage/config" \
    LIBGL_ALWAYS_SOFTWARE=1 xvfb-run -a -s '-screen 0 1440x900x24' \
    sh -eu -c '
        "$1" --demo &
        pid=$!
        trap "kill $pid 2>/dev/null || :; wait $pid 2>/dev/null || :" EXIT
        window=$(timeout 15s xdotool search --onlyvisible --sync --limit 1 --name "Mars SSH")
        xdotool windowsize "$window" 1050 700
        xdotool getwindowgeometry "$window"
        kill -0 "$pid"
    ' sh "$stage/usr/bin/mars-ssh"
printf 'Тестовая установка: %s\n' "$stage"
```

Для Wayland запустите **mars-ssh --demo-hosts** без переменной DISPLAY.
Откройте nyc-api, затем **Split right** → fra-01 и **Split below** → ams-02.
Откройте поиск ещё раз, введите текст и нажмите Esc. Ввод должен вернуться
в ams-02, а текст поиска не должен попасть ни в одну оболочку. Проверьте
независимость команд, перетащите разделители и проверьте **stty size** в
каждой панели. Это локальные Bash PTY с демонстрационными именами, а не SSH.
В одной панели запустите `vim -Nu NONE -n` и выйдите через `:q!`. Убедитесь,
что соседняя панель не получила нажатий. Не вводите настоящие секреты в Draft.

## Как оценить задержку

Для проверки на машине с медленной сетью отдельно сравнивают время от
нажатия до первого видимого изменения Draft и время от Enter до ответа
командной оболочки. Черновик исключает ожидание сети при редактировании,
но не ускоряет удалённое исполнение. Тесты egui не измеряют задержку экрана.

## Стабилизация 0.2.1

Проверено в нативном Wayland/Weston, с реальным системным буфером и
локальным PTY. Для быстрых и медленных нажатий Ctrl+Shift+C/V копировали и
вставляли одни и те же байты, обычный Ctrl+V не читал буфер. Проверены
перетаскивание и перестановка панелей, сохранение фокуса и диапазон
590–1440 px, включая меню узкой панели. Автоматический тест с отказом
вставки и Enter в том же кадре проверяет, что незавершённая команда
не выполнится в обычном терминале и в локальном черновике.

`cargo test --locked`: 103 пройденных теста. Отдельно пройден
[`scripts/test-loopback.py`](../scripts/test-loopback.py) с реальным OpenSSH
на localhost, намеренным обрывом и проверкой отсутствия повтора ввода.
В среде стенда сокет мультиплексора запрещён, поэтому этот конкретный
сквозной тест использовал `MARS_TEST_ALLOW_NO_MUX=1`. Production-путь с
сокетом предназначен для проверки в обычной Linux-сессии; нативный X11
на стенде не запускался.

## Интерфейс 0.2.2

Сценарии `src/headless_v022.rs` запускают настоящий egui App::update:
Add your first host при 590×390 и 1440×900, закрытие через Escape,
кнопку × и Cancel, прокрутка и ошибки формы, промежуточные кадры
открытия/закрытия и Reduce motion, отдельное закрытие текущей или
фоновой вкладки с сохранением другого локального PTY. В сцене
с несколькими панелями смена вида не анимирует сетку терминала.

## Scrollback 0.4.0

В локальном демо выполните `seq 1 800`. Протяните от конца числа внизу
к началу строки наверху, удерживайте около двух секунд и отпустите.
Позиция внизу должна расти и остановиться после отпускания. Скопируйте
выделенное в обычный редактор и проверьте границы: должно быть видно больше
одного экрана последовательных чисел. Повторите сверху вниз и с колесом.
Проверьте Shift+Home, Shift+End и обычный ввод. После разделения окна
на два разных хоста навигация в одной части не должна двигать другую.
Нажатие Back to live в неактивной части должно вернуть фокус именно ей.

Точечные регрессии: `cargo test --locked --release terminal::tests`,
`cargo test --locked --release held_edge`,
`cargo test --locked --release scrolling_from_a_background`.

## 0.5 catalogue and workspace

- `cargo test --release --locked --offline`: 184 passed, 2 opt-in SSH fixtures
  not run. New coverage: card grid bounds, last incomplete row, view switching
  without activation, pane region separation, and preserving two open PTYs.
- `cargo fmt --all -- --check` and `cargo clippy --locked --offline --all-targets
  -- -D warnings` passed. No changes to transport, credentials or profile format.
- Real Weston/Wayland captures at 1440×900, 900×640 and 590×390 show the
  catalogue, list switch, quick group filter, compact tree and editor.
- Two local Bash PTYs labeled nyc-api and fra-01 remained independent across
  Focus and Split. Navigating inside Focus accepted input in the selected
  existing shell, and both unique outputs remained after restoring Split.
- No live remote hosts, personal config or real keyring were used in this pass.
