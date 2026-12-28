#!/usr/bin/env bash
# Публикует хвост лога сборки как аннотацию к проверке,
# чтобы ошибки были видны через API GitHub.
set -u
LOG="${1:-build.log}"
if [ -f "$LOG" ]; then
  TEXT=$(tail -c 55000 "$LOG")
else
  TEXT="файл лога не найден: $LOG"
fi
TEXT=${TEXT//'%'/'%25'}
TEXT=${TEXT//$'\r'/}
TEXT=${TEXT//$'\n'/'%0A'}
echo "::error title=Ошибка сборки (Linux/Android)::${TEXT}"
