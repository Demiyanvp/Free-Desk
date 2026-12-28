param(
    [string]$Path = "build.log",
    [string]$Title = "Ошибка сборки"
)

# Публикует ошибки сборки в виде аннотаций GitHub Actions
# (они читаются через API, даже если журнал недоступен).

$lines = @()
if (Test-Path $Path) {
    $lines = @(Get-Content -Path $Path)
} else {
    $lines = @("Файл лога не найден: $Path")
}

$keep = New-Object System.Collections.Generic.List[string]
$pattern = '^(error(\[[A-Za-z0-9_]+\])?:|\s+-->|\s+\||FAILED|failures:|panicked at|error: aborting|warning: unused|Execution failed for task)'

$i = 0
while ($i -lt $lines.Count) {
    if ($lines[$i] -match $pattern) {
        $end = [Math]::Min($i + 8, $lines.Count)
        for ($j = $i; $j -lt $end; $j++) {
            $keep.Add($lines[$j])
        }
        $i = $end
    } else {
        $i++
    }
}

if ($keep.Count -eq 0) {
    $start = [Math]::Max(0, $lines.Count - 100)
    for ($j = $start; $j -lt $lines.Count; $j++) {
        $keep.Add($lines[$j])
    }
}

$text = ($keep -join "`n")
if ([string]::IsNullOrWhiteSpace($text)) {
    $text = "Сборка завершилась с ошибкой, но в логе нет строк с описанием ошибки."
}

$chunkSize = 3800
$number = 0
for ($p = 0; $p -lt $text.Length -and $number -lt 10; $p += $chunkSize) {
    $len = [Math]::Min($chunkSize, $text.Length - $p)
    $part = $text.Substring($p, $len)
    $part = $part.Replace("%", "%25").Replace("`r", "").Replace("`n", "%0A")
    $number++
    Write-Host "::error title=$Title [$number]::$part"
}
