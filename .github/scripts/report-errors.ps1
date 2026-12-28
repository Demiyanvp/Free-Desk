param([string]$Path = "build.log")

$text = ""
if (Test-Path $Path) {
    $text = Get-Content $Path -Raw
} else {
    $text = "файл лога не найден: $Path"
}

# Оставляем самую полезную часть: от первой ошибки до конца.
$idx = $text.IndexOf("error")
if ($idx -gt 0) {
    $text = $text.Substring($idx)
}
if ($text.Length -gt 55000) {
    $text = $text.Substring(0, 55000)
}

$text = $text.Replace("%", "%25").Replace("`r", "").Replace("`n", "%0A")
Write-Host "::error title=Ошибка сборки (Windows)::$text"
