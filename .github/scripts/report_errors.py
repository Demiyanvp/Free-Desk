#!/usr/bin/env python3
"""Публикует ошибки сборки в виде аннотаций GitHub Actions.

Аннотации читаются через API GitHub, поэтому ошибки компиляции видны
даже там, где прямой доступ к журналам закрыт.

Использование: report_errors.py <файл-лога> "<название шага>"
"""

import re
import sys

CHUNK = 3800
MAX_ANNOTATIONS = 10

PATTERN = re.compile(
    r"(^error(\[[A-Za-z0-9_]+\])?:"
    r"|^\s+-->"
    r"|^\s+\|"
    r"|^FAILED"
    r"|^failures:"
    r"|panicked at"
    r"|error: aborting"
    r"|^warning: unused"
    r"|Execution failed for task"
    r"|> Task .*FAILED"
    r"|^FAILURE: Build failed)"
)


def main() -> int:
    log_path = sys.argv[1] if len(sys.argv) > 1 else "build.log"
    title = sys.argv[2] if len(sys.argv) > 2 else "Ошибка сборки"

    try:
        with open(log_path, "r", encoding="utf-8", errors="replace") as handle:
            lines = handle.read().splitlines()
    except OSError:
        lines = [f"Файл лога не найден: {log_path}"]

    keep = []
    index = 0
    while index < len(lines):
        if PATTERN.search(lines[index]):
            keep.extend(lines[index : index + 8])
            index += 8
        else:
            index += 1

    if not keep:
        keep = lines[-100:]
    text = "\n".join(keep)
    if not text.strip():
        text = "Сборка завершилась с ошибкой, но в логе нет строк с описанием ошибки."

    escaped_all = text
    for number in range(MAX_ANNOTATIONS):
        start = number * CHUNK
        if start >= len(escaped_all):
            break
        part = escaped_all[start : start + CHUNK]
        part = part.replace("%", "%25").replace("\r", "").replace("\n", "%0A")
        print(f"::error title={title} [{number + 1}]::{part}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
