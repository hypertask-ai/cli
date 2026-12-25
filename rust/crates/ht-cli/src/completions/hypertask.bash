_hypertask() {
    local cur=${COMP_WORDS[COMP_CWORD]} at=hypertask subs= opts= valued= pending= word
    _hypertask_table "$at"
    for word in "${COMP_WORDS[@]:1:COMP_CWORD-1}"; do
        if [[ $word == '=' ]]; then
            pending=1
        elif [[ -n $pending ]]; then
            pending=
        elif [[ $word == -* ]]; then
            if [[ " $valued " == *" $word "* ]]; then pending=1; fi
        elif _hypertask_next "$at $word"; then
            _hypertask_table "$at"
        fi
    done
    COMPREPLY=()
    if [[ -z $pending && $cur != '=' ]]; then
        COMPREPLY=($(compgen -W "$subs $opts" -- "$cur"))
    fi
}

complete -o bashdefault -o default -F _hypertask hypertask
