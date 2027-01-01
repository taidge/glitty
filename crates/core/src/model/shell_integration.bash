# Sourced once by interactive Bash via --init-file. The launcher prepends
# __glitty_login and __glitty_fixture as literal 0/1 assignments.
[[ $- == *i* ]] || return 0

if [[ $__glitty_fixture == 1 ]]; then
    HISTFILE=/dev/null
fi
if [[ $__glitty_login == 1 ]]; then
    if [[ $__glitty_fixture != 1 && -f /etc/profile && -r /etc/profile ]]; then
        builtin source /etc/profile
    fi
    if [[ -n ${HOME-} ]]; then
        for __glitty_file in "$HOME/.bash_profile" "$HOME/.bash_login" "$HOME/.profile"; do
            if [[ -f $__glitty_file && -r $__glitty_file ]]; then
                builtin source "$__glitty_file"
                break
            fi
        done
        unset __glitty_file
    fi
elif [[ -n ${HOME-} && -f $HOME/.bashrc && -r $HOME/.bashrc ]]; then
    builtin source "$HOME/.bashrc"
fi
if [[ ${__glitty_fixture-0} == 1 ]]; then
    HISTFILE=/dev/null
fi
unset __glitty_login __glitty_fixture

# Don't install a second prompt protocol. Other OSCs, such as Git Bash's
# title, remain part of the user's prompt and are rendered as usual.
case ${PS1-} in
    *']633;A'*|*']133;A'*) return 0 ;;
esac

__glitty_phase=first
__glitty_marker=$'\033]633;C\007'
__glitty_ps0=0

__glitty_before_prompt() {
    local status=$?
    # Finish before user prompt hooks print anything. Give those hooks the
    # original PS1 so they can rebuild it dynamically without nesting marks.
    case $__glitty_phase in
        first) ;;
        idle) builtin printf '\033]633;D\007' >&2 ;;
        *) builtin printf '\033]633;D;%d\007' "$status" >&2 ;;
    esac
    __glitty_phase=prompt
    if [[ -n ${__glitty_wrapped-} && ${PS1-} == "${__glitty_wrapped-}" ]]; then
        PS1=$__glitty_original
    fi
    return "$status"
}

__glitty_directory() {
    local path=${PWD-} backslash='\' semicolon='\x3b' space='\x20'
    case ${OSTYPE-} in
        msys*|cygwin*) path=$(builtin pwd -W 2>/dev/null) || path= ;;
    esac
    # Send an explicitly unavailable location for invalid data. Omitting
    # the property would leave the previous directory active for links.
    if [[ ${#path} -gt 4096 || $path == *[[:cntrl:]]* ]]; then
        path=
    else
        path=${path//"$backslash"/"$backslash$backslash"}
        path=${path//';'/"$semicolon"}
        path=${path//' '/"$space"}
    fi
    builtin printf '\033]633;P;Cwd=%s\007' "$path" >&2
}

__glitty_after_prompt() {
    local status=$?
    __glitty_directory
    __glitty_original=${PS1-}
    # Readline must not count the OSC bytes as editable screen columns.
    __glitty_wrapped='\[\033]633;A\007\]'"$__glitty_original"'\[\033]633;B\007\]'
    PS1=$__glitty_wrapped
    if [[ $__glitty_ps0 == 1 ]]; then
        if [[ ${PS0-} != "$__glitty_marker"* ]]; then
            PS0=$__glitty_marker${PS0-}
        fi
    fi
    if [[ $__glitty_ps0 == 0 ]]; then
        __glitty_phase=idle
    else
        __glitty_phase=armed
    fi
    return "$status"
}

# PS0 is printed once after parsing an interactive command, before executing
# it. Older Bash has only DEBUG, which can fire many times per command.
if (( BASH_VERSINFO[0] > 4 || (BASH_VERSINFO[0] == 4 && BASH_VERSINFO[1] >= 4) )); then
    __glitty_ps0=1
elif [[ -z $(trap -p DEBUG) ]]; then
    __glitty_preexec() {
        if [[ $__glitty_phase == idle && ${FUNCNAME[1]-} != __glitty_* &&
              $BASH_COMMAND != __glitty_before_prompt && $BASH_COMMAND != __glitty_after_prompt ]]; then
            __glitty_phase=running
            builtin printf '%s' "$__glitty_marker" >&2
        fi
        return 0
    }
    trap '__glitty_preexec' DEBUG
else
    # Preserve an existing debugger on older shells. We can still report
    # the prompt and status, but cannot mark the start of execution.
    __glitty_ps0=unavailable
fi

# Bash 5.1 introduced array-valued PROMPT_COMMAND. Keep an array's entries
# separate, and leave a scalar as shell code with its own line boundaries.
if (( BASH_VERSINFO[0] > 5 || (BASH_VERSINFO[0] == 5 && BASH_VERSINFO[1] >= 1) )) &&
    [[ $(builtin declare -p PROMPT_COMMAND 2>/dev/null) == 'declare -a'* ]]; then
    PROMPT_COMMAND=(__glitty_before_prompt "${PROMPT_COMMAND[@]}" __glitty_after_prompt)
else
    PROMPT_COMMAND=$'__glitty_before_prompt\n'"${PROMPT_COMMAND-}"$'\n__glitty_after_prompt'
fi
