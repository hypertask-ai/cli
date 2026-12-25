_hypertask() {
    local at=hypertask pending= word
    local -a subs opts valued
    _hypertask_table "$at"
    for word in "${(@)words[2,CURRENT-1]}"; do
        if [[ -n $pending ]]; then
            pending=
        elif [[ $word == -* ]]; then
            if (( ${valued[(Ie)$word]} )); then pending=1; fi
        elif _hypertask_next "$at $word"; then
            _hypertask_table "$at"
        fi
    done
    if [[ -n $pending || $PREFIX == --*=* ]]; then
        _files
    elif [[ $PREFIX == -* || ${#subs} -eq 0 ]]; then
        _describe -t options option opts
    else
        _describe -t commands command subs
    fi
}

if [ "$funcstack[1]" = "_hypertask" ]; then
    _hypertask "$@"
else
    compdef _hypertask hypertask
fi
