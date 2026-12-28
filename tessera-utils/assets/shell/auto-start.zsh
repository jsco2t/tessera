# Only in interactive shells with a terminal, not running a -c command.
if [[ -z "$TESSERA" && -o interactive && -z "$ZSH_EXECUTION_STRING" && -t 0 ]]; then
    if [[ "$TESSERA_AUTO_ATTACH" == "true" ]]; then
        tessera attach -c
    else
        tessera
    fi

    if [[ "$TESSERA_AUTO_EXIT" == "true" ]]; then
        exit
    fi
fi
