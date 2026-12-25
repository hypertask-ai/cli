function __hypertask_complete
    set -l at hypertask
    set -l subs
    set -l opts
    set -l valued
    set -l pending
    __hypertask_table "$at"
    set -l typed (commandline -opc)
    set -e typed[1]
    for word in $typed
        if test -n "$pending"
            set pending
        else if string match -q -- '-*' $word
            if contains -- $word $valued
                set pending 1
            end
        else if __hypertask_next "$at $word"
            __hypertask_table "$at"
        end
    end
    if test -n "$pending"
        __fish_complete_path (commandline -ct)
    else
        printf '%s\n' $subs $opts
    end
end

complete -c hypertask -f -a '(__hypertask_complete)'
