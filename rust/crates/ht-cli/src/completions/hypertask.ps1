Register-ArgumentCompleter -Native -CommandName hypertask -ScriptBlock {
    param($wordToComplete, $commandAst, $cursorPosition)
    $at = 'hypertask'
    $table = __hypertask_table $at
    $pending = $false
    $typed = $commandAst.CommandElements | Select-Object -Skip 1 |
        Where-Object { $_.Extent.EndOffset -lt $cursorPosition }
    foreach ($element in $typed) {
        $word = $element.Extent.Text
        if ($pending) {
            $pending = $false
        } elseif ($word.StartsWith('-')) {
            $pending = $table.Valued -ccontains $word
        } else {
            $next = __hypertask_next "$at $word"
            if ($next) {
                $at = $next
                $table = __hypertask_table $at
            }
        }
    }
    if ($pending) { return }
    foreach ($entry in $table.Subs + $table.Opts) {
        $name, $about = $entry -split "`t", 2
        if ($name.StartsWith($wordToComplete, [StringComparison]::Ordinal)) {
            if (-not $about) { $about = $name }
            [System.Management.Automation.CompletionResult]::new($name, $name, 'ParameterValue', $about)
        }
    }
}
